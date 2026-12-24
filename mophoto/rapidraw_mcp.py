"""Local stdio MCP server for RapidRAW's headless CLI."""
import argparse
import base64
from copy import deepcopy
from datetime import datetime, timezone
import json
import os
from pathlib import Path
import secrets
import sys
import time

from bridge import VERSION
from bridge.engine import Bridge, DEFAULT_RR, Control
from bridge import schema as bridge_schema
from bridge.storage import DEFAULT_ADJUSTMENTS, adjust, parse, read_side, sha, versions


SERVER_VERSION = '0.2.0'
PLAN_TTL = 900
PROTOCOLS = ('2024-11-05', '2025-03-26', '2025-06-18', '2025-11-25')


def annotations(readonly=False, destructive=False, idempotent=False):
    return dict(readOnlyHint=readonly, destructiveHint=destructive,
                idempotentHint=idempotent, openWorldHint=False)


def tool(name, description, properties=None, required=(), readonly=False,
         destructive=False, idempotent=False):
    return dict(name=name, description=description,
                inputSchema=dict(type='object', properties=properties or {},
                                 additionalProperties=False, required=list(required)),
                annotations=annotations(readonly, destructive, idempotent))


def edit_properties(required_edit=False):
    properties = dict(
        file=deepcopy(bridge_schema.path),
        expected=deepcopy(bridge_schema.expected),
        set=deepcopy(bridge_schema.patch),
        delta=deepcopy(bridge_schema.edits['delta']),
    )
    if required_edit:
        properties['file'] = deepcopy(bridge_schema.path)
    return properties


LIST_FILTERS = {
    'camera': {'type': 'string', 'maxLength': 250},
    'lens': {'type': 'string', 'maxLength': 250},
    'rating': {'type': 'integer', 'minimum': 0, 'maximum': 5},
    'since': {'type': 'string', 'pattern': r'^\d{4}-\d{2}-\d{2}$'},
    'until': {'type': 'string', 'pattern': r'^\d{4}-\d{2}-\d{2}$'},
}
PAGE = {
    'limit': {'type': 'integer', 'minimum': 1, 'maximum': 200},
    'offset': {'type': 'integer', 'minimum': 0},
}

EDIT_TOOL_PROPS = edit_properties()
EXPORT_PROPS = deepcopy(bridge_schema.variants['export']['properties'])
EXPORT_PROPS.pop('op')
EXPORT_PROPS.pop('size', None)


TOOLS = [
    tool('rapidraw_status',
         '查看本地 RapidRAW CLI 授权目录、可执行文件和最近任务状态。',
         readonly=True, idempotent=True),
    tool('rapidraw_scan',
         '只读扫描授权目录中的 JPEG/NEF，返回文件名、尺寸、相机、镜头、评分和 sidecar revision。',
         dict(recursive={'type': 'boolean', 'default': False}, **LIST_FILTERS, **PAGE),
         readonly=True, idempotent=True),
    tool('rapidraw_catalog',
         '只读查询 RapidRAW 本地图库索引，并限制在当前授权目录内。',
         dict(**LIST_FILTERS, **PAGE), readonly=True, idempotent=True),
    tool('rapidraw_info',
         '读取一张照片的尺寸、EXIF 摘要、评分、标签和 sidecar revision。',
         dict(file=deepcopy(bridge_schema.path)), ['file'], readonly=True, idempotent=True),
    tool('rapidraw_get_edits',
         '读取照片的完整 .rrdata 参数与 revision；expected 以此为准。',
         dict(file=deepcopy(bridge_schema.path)), ['file'], readonly=True, idempotent=True),
    tool('rapidraw_history',
         '列出照片可回滚的 sidecar 备份版本。',
         dict(file=deepcopy(bridge_schema.path)), ['file'], readonly=True, idempotent=True),
    tool('rapidraw_preview',
         '通过 RapidRAW CLI 渲染当前编辑或原片的小图，并作为 MCP 图片返回。不修改原片或 sidecar。',
         dict(file=deepcopy(bridge_schema.path),
              size={'type': 'integer', 'minimum': 64, 'maximum': 2048, 'default': 960},
              rendered={'type': 'boolean', 'default': True}),
         ['file'], readonly=True, idempotent=True),
    tool('rapidraw_export',
         '调用原版 RapidRAW headless CLI 把照片及当前/临时参数导出为 JPEG、PNG、TIFF 或 WebP。支持质量、sRGB/Display-P3/Adobe RGB/ProPhoto RGB/Rec.2020 和 TIFF 8/16 位；默认质量 90、sRGB、JPEG，绝不覆盖已有文件。',
         EXPORT_PROPS, ['file', 'out'], destructive=False, idempotent=False),
    tool('rapidraw_contact_sheet',
         '为若干照片生成 JPEG 联系表，便于浏览选片。输出必须是授权目录内尚不存在的新文件。',
         dict(files=deepcopy(bridge_schema.files), out=deepcopy(bridge_schema.path),
              columns={'type': 'integer', 'minimum': 1, 'maximum': 8},
              size={'type': 'integer', 'minimum': 96, 'maximum': 600}),
         ['files', 'out']),
    tool('rapidraw_compare_sheet',
         '把 2 至 8 张照片按原片或当前编辑并列比较，输出新的 JPEG 比较图。',
         dict(files=deepcopy(bridge_schema.variants['compare']['properties']['files']),
              out=deepcopy(bridge_schema.path),
              labels=deepcopy(bridge_schema.variants['compare']['properties']['labels']),
              size={'type': 'integer', 'minimum': 200, 'maximum': 1600}),
         ['files', 'out']),
    tool('rapidraw_propose_edit',
         '以 expected revision 生成调色提案：只读取并计算 old → new 差异，不写文件。随后可用 rapidraw_commit 和返回的原样 confirm 应用；通常无需等待用户逐次确认。',
         EDIT_TOOL_PROPS, ['file', 'expected'], readonly=True, idempotent=True),
    tool('rapidraw_propose_rate',
         '生成评分变更提案（0 至 5），不写文件。随后可用 rapidraw_commit 原生写入 .rrdata；通常无需等待用户逐次确认。',
         dict(file=deepcopy(bridge_schema.path), expected=deepcopy(bridge_schema.expected),
              rating={'type': 'integer', 'minimum': 0, 'maximum': 5}),
         ['file', 'expected', 'rating'], readonly=True, idempotent=True),
    tool('rapidraw_propose_rollback',
         '生成回滚到某个已验证备份的提案，不写文件。随后可用 rapidraw_commit 恢复 sidecar；通常无需等待用户逐次确认。',
         dict(file=deepcopy(bridge_schema.path), expected=deepcopy(bridge_schema.expected),
              version={'type': 'string', 'minLength': 4, 'maxLength': 110}),
         ['file', 'expected'], readonly=True, idempotent=True),
    tool('rapidraw_commit',
         '提交此前 propose 生成的提案。plan_token 只能用一次、15 分钟过期；并发修改会拒绝且不自动重试。',
         dict(plan_token={'type': 'string', 'pattern': r'^[0-9a-f]{32}$'},
              confirm={'type': 'string', 'minLength': 1, 'maxLength': 4000}),
         ['plan_token', 'confirm'], destructive=True),
]
TOOL_BY_NAME = {entry['name']: entry for entry in TOOLS}


def flatten(value, prefix=''):
    if isinstance(value, dict) and value:
        result = {}
        for key, item in value.items():
            result.update(flatten(item, f'{prefix}.{key}' if prefix else key))
        return result
    if isinstance(value, dict):
        return {}
    return {prefix: value}


def display(value):
    rendered = json.dumps(value, ensure_ascii=False, separators=(',', ':'), allow_nan=False)
    return rendered if len(rendered) <= 160 else rendered[:157] + '...'


def changes(before, after):
    old, new = flatten(before), flatten(after)
    rows = []
    for path in sorted(old.keys() | new.keys()):
        if path not in old or path not in new or old[path] != new[path]:
            rows.append(dict(path='adjustments.' + path if path else 'adjustments',
                             before=old.get(path), after=new.get(path),
                             old=display(old[path]) if path in old else '未设置',
                             new=display(new[path]) if path in new else '未设置'))
    return rows


def summary(rows):
    return '; '.join(f"{row['path']}: {row['old']} → {row['new']}" for row in rows)


def bounded_summary(text, limit=3900):
    return text if len(text) <= limit else text[:limit - 28] + ' ... (摘要已截断，见 details)'


def valid_expected(value):
    return isinstance(value, str) and (value == 'missing' or
                                       len(value) == 64 and all(c in '0123456789abcdef' for c in value))


def arguments(name, args):
    if type(args) is not dict:
        raise ValueError('工具参数必须是对象')
    spec = TOOL_BY_NAME[name]['inputSchema']
    unknown = set(args) - set(spec['properties'])
    missing = set(spec['required']) - set(args)
    if unknown or missing:
        raise ValueError('参数缺失或不在白名单: ' + ', '.join(sorted(unknown | missing)))
    return args


class CliServer:
    def __init__(self, root, rapidraw):
        self.bridge = Bridge(root, rapidraw)
        self.root = self.bridge.album.root
        self.plans = {}

    def one(self, task):
        status = self.bridge.run(dict(version=1, tasks=[task]), Control())
        if not status.get('results'):
            raise ValueError(status.get('error') or 'RapidRAW 未返回结果')
        row = status['results'][0]
        if not row.get('ok'):
            raise ValueError(row.get('error') or 'RapidRAW 操作失败')
        return row['data']

    def paged(self, task, args):
        limit, offset = args.get('limit', 100), args.get('offset', 0)
        if type(limit) is not int or not 1 <= limit <= 200:
            raise ValueError('limit 必须是 1 到 200')
        if type(offset) is not int or offset < 0:
            raise ValueError('offset 必须是非负整数')
        data = self.one(task)
        items = data.get('items', [])
        page = items[offset:offset + limit]
        result = dict(ok=True, items=page, total=len(items), offset=offset, limit=limit)
        if 'errors' in data:
            result['errors'] = data['errors']
        return result

    def plan(self, task, summary_text, details):
        now = int(time.time())
        self.plans = {key: row for key, row in self.plans.items() if row['expires'] > now}
        token = secrets.token_hex(16)
        expires = now + PLAN_TTL
        summary_text = bounded_summary(summary_text)
        self.plans[token] = dict(task=task, summary=summary_text, expires=expires)
        return dict(ok=True, changed=True, plan_token=token, summary=summary_text,
                    details=details, expires_at=datetime.fromtimestamp(expires, timezone.utc).isoformat())

    def call(self, name, args):
        arguments(name, args)
        if name == 'rapidraw_status':
            status = self.one(dict(op='status'))
            return dict(ok=True, server_version=SERVER_VERSION, bridge_version=VERSION,
                        mode='headless-cli', **status)
        if name == 'rapidraw_scan':
            task = dict(op='scan', **args)
            if 'limit' in args or 'offset' in args:
                task.pop('limit', None)
                task.pop('offset', None)
            return self.paged(task, args)
        if name == 'rapidraw_catalog':
            task = {k: v for k, v in args.items() if k not in ('limit', 'offset')}
            return self.paged(dict(op='catalog', **task), args)
        if name == 'rapidraw_info':
            row = self.one(dict(op='info', **args))
            exif = row.pop('exif', {})
            keys = ('Make', 'Model', 'LensModel', 'DateTimeOriginal', 'ExposureTime',
                    'FNumber', 'PhotographicSensitivity', 'FocalLength', 'FocalLengthIn35mmFilm',
                    'Orientation', 'Software')
            row['exif'] = {key: exif[key] for key in keys if key in exif}
            return dict(ok=True, **row)
        if name == 'rapidraw_get_edits':
            data = self.one(dict(op='get-edits', **args))
            return dict(ok=True, **data)
        if name == 'rapidraw_history':
            return dict(ok=True, **self.one(dict(op='history', **args)))
        if name == 'rapidraw_preview':
            return self.preview(args)
        if name == 'rapidraw_export':
            task = dict(op='export', **args)
            data = self.one(task)
            return dict(ok=True, **data)
        if name == 'rapidraw_contact_sheet':
            task = dict(op='contact-sheet', **args)
            return dict(ok=True, **self.one(task))
        if name == 'rapidraw_compare_sheet':
            task = dict(op='compare', **args)
            return dict(ok=True, **self.one(task))
        if name == 'rapidraw_propose_edit':
            return self.propose_edit(args)
        if name == 'rapidraw_propose_rate':
            return self.propose_rate(args)
        if name == 'rapidraw_propose_rollback':
            return self.propose_rollback(args)
        if name == 'rapidraw_commit':
            return self.commit(args)
        raise ValueError('未知工具')

    def preview(self, args):
        file = args['file']
        size = args.get('size', 960)
        rendered = args.get('rendered', True)
        if type(size) is not int or not 64 <= size <= 2048:
            raise ValueError('size 必须是 64 到 2048 的整数')
        if type(rendered) is not bool:
            raise ValueError('rendered 必须是布尔值')
        name = f'.mophoto-preview-{secrets.token_hex(12)}.jpg'
        path = self.root / name
        try:
            data = self.one(dict(op='preview', file=file, out=name, size=size, rendered=rendered))
            raw = path.read_bytes()
            return (dict(ok=True, **data, image=dict(mimeType='image/jpeg', bytes=len(raw))),
                    [dict(type='image', data=base64.b64encode(raw).decode('ascii'),
                          mimeType='image/jpeg')])
        finally:
            path.unlink(missing_ok=True)

    def propose_edit(self, args):
        if ('set' in args) == ('delta' in args):
            raise ValueError('set 与 delta 必须且只能提供一个')
        expected = args['expected']
        if not valid_expected(expected):
            raise ValueError('expected 必须是 revision 或 missing')
        file = args['file']
        photo = self.bridge.album.photo(file)
        raw, data = read_side(self.bridge.album.side(photo))
        if sha(raw) != expected:
            raise ValueError('参数版本已变化，请先重新调用 rapidraw_get_edits')
        task = dict(op='apply-edits', **args)
        bridge_schema.validate(dict(version=1, tasks=[task]))
        before = deepcopy(data.get('adjustments') or {})
        after_data = deepcopy(data)
        adjust(after_data, task)
        after = after_data.get('adjustments') or {}
        rows = changes(before, after)
        if not rows:
            return dict(ok=True, changed=False, summary='没有数值变化')
        text = f"{file} 调色: {summary(rows)}"
        return self.plan(task, text, dict(file=file, expected=expected, changes=rows))

    def propose_rate(self, args):
        rating = args['rating']
        if type(rating) is not int or not 0 <= rating <= 5:
            raise ValueError('rating 必须是 0 到 5 的整数')
        file, expected = args['file'], args['expected']
        if not valid_expected(expected):
            raise ValueError('expected 必须是 revision 或 missing')
        photo = self.bridge.album.photo(file)
        raw, data = read_side(self.bridge.album.side(photo))
        if sha(raw) != expected:
            raise ValueError('参数版本已变化，请先重新调用 rapidraw_info')
        old = data.get('rating', 0)
        if old == rating:
            return dict(ok=True, changed=False, summary='评分未变化')
        rows = [dict(path='rating', before=old, after=rating)]
        text = f'{file} 评分: {old} → {rating}'
        return self.plan(dict(op='rate', **args), text,
                         dict(file=file, expected=expected, changes=rows))

    def propose_rollback(self, args):
        file, expected = args['file'], args['expected']
        if not valid_expected(expected):
            raise ValueError('expected 必须是 revision 或 missing')
        photo = self.bridge.album.photo(file)
        raw, current = read_side(self.bridge.album.side(photo))
        if sha(raw) != expected:
            raise ValueError('参数版本已变化，请先重新调用 rapidraw_history')
        ids = versions(self.bridge.album, photo)
        if not ids:
            raise ValueError('暂无备份')
        version = args.get('version', ids[0])
        if version not in ids:
            raise ValueError('无此版本')
        target = (self.bridge.album.history_dir(photo) / version).read_bytes()
        if version.endswith('-missing.bak'):
            if target:
                raise ValueError('备份校验失败')
            target_sha = 'missing'
        else:
            target_sha = sha(target)
            if not version.endswith('-' + target_sha + '.bak'):
                raise ValueError('备份校验失败')
        restored = (dict(version=1, rating=0, tags=None, adjustments=deepcopy(DEFAULT_ADJUSTMENTS))
                    if target_sha == 'missing' else parse(target))
        rows = []
        if current.get('rating', 0) != restored.get('rating', 0):
            rows.append(dict(path='rating', before=current.get('rating', 0),
                             after=restored.get('rating', 0),
                             old=display(current.get('rating', 0)),
                             new=display(restored.get('rating', 0))))
        if (current.get('tags') or []) != (restored.get('tags') or []):
            rows.append(dict(path='tags', before=current.get('tags'), after=restored.get('tags'),
                             old=display(current.get('tags')), new=display(restored.get('tags'))))
        rows.extend(changes(current.get('adjustments') or {}, restored.get('adjustments') or {}))
        detail = summary(rows) or f'{expected} → {target_sha}'
        text = f'{file} 回滚到备份 {version}: {detail}'
        task = dict(op='rollback', **args)
        return self.plan(task, text, dict(file=file, expected=expected,
                                          backup=version, revision=target_sha, changes=rows))

    def commit(self, args):
        token, confirm = args['plan_token'], args['confirm']
        record = self.plans.get(token)
        if record is None:
            raise ValueError('提案不存在或已使用，请重新生成')
        if record['expires'] <= time.time():
            self.plans.pop(token, None)
            raise ValueError('提案已过期，请重新生成提案')
        if confirm != record['summary']:
            raise ValueError('confirm 必须与提案摘要完全一致')
        record = self.plans.pop(token)
        result = self.one(record['task'])
        return dict(ok=True, summary=record['summary'], **result)


def reply_text(data):
    return [dict(type='text', text=json.dumps(data, ensure_ascii=False, allow_nan=False))]


class Mcp:
    def __init__(self, cli):
        self.cli = cli

    def initialize(self, params):
        version = params.get('protocolVersion')
        return dict(protocolVersion=version if version in PROTOCOLS else '2025-06-18',
                    capabilities={'tools': {'listChanged': False}},
                    serverInfo=dict(name='rapidraw-cli', version=SERVER_VERSION),
                    instructions=('RapidRAW CLI MCP 仅能访问 --root 指定的本地目录。'
                                  '先 scan/info/get_edits；修改 sidecar 必须先 propose，再用返回的 plan_token '
                                  '和原样 confirm 调 commit。可在同一轮自动完成，无需逐次等待用户确认；'
                                  '服务器已强制过期、一次性与冲突校验。'
                                  '导出和渲染会启动原版 headless CLI；若 GUI 占用单实例，请先正常退出。'
                                  '不覆盖已有文件，不改原片。'))

    def handle(self, req):
        method = req['method']
        params = req.get('params') or {}
        if method == 'initialize':
            return self.initialize(params)
        if method == 'ping':
            return {}
        if method == 'tools/list':
            return dict(tools=TOOLS)
        if method == 'resources/list':
            return dict(resources=[])
        if method == 'tools/call':
            name = params.get('name')
            if name not in TOOL_BY_NAME:
                raise ValueError('未知工具')
            try:
                data = self.cli.call(name, params.get('arguments', {}))
            except Exception as exc:
                return dict(isError=True, content=reply_text(
                    dict(ok=False, error=str(exc) or 'RapidRAW 操作失败', kind=type(exc).__name__)))
            if isinstance(data, tuple):
                result, extra = data
                return dict(content=reply_text(result) + extra)
            return dict(content=reply_text(data))
        raise KeyError(method)

    def serve(self):
        for line in sys.stdin.buffer:
            reply = dict(jsonrpc='2.0', id=None)
            try:
                req = json.loads(line)
                if 'id' not in req:
                    continue
                reply['id'] = req['id']
                reply['result'] = self.handle(req)
            except Exception as exc:
                reply['error'] = dict(code=-32601 if isinstance(exc, KeyError) else -32602,
                                      message=str(exc))
            print(json.dumps(reply, ensure_ascii=False, allow_nan=False), flush=True)


def main():
    if sys.stdout:
        sys.stdout.reconfigure(encoding='utf-8', errors='replace')
    if sys.stderr:
        sys.stderr.reconfigure(encoding='utf-8', errors='replace')
    parser = argparse.ArgumentParser(description='RapidRAW headless CLI MCP server')
    parser.add_argument('--root', required=True)
    parser.add_argument('--rapidraw', default=os.environ.get('RAPIDRAW_EXE') or DEFAULT_RR)
    args = parser.parse_args()
    if args.root.startswith(('\\\\', '//')) or not Path(args.root).is_absolute():
        parser.error('--root 必须是本地绝对目录')
    root = Path(args.root).resolve(strict=True)
    if not root.is_dir():
        parser.error('--root 必须是目录')
    Mcp(CliServer(root, args.rapidraw)).serve()


if __name__ == '__main__':
    main()
