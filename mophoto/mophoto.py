import argparse
import json
from pathlib import Path
import sys

from bridge.engine import Bridge, DEFAULT_RR
from bridge.storage import parse, require
from bridge.schema import variants

HOME = Path(sys.executable if getattr(sys, 'frozen', False) else __file__).resolve().parent
CONFIG = HOME/'config.json'


class Parser(argparse.ArgumentParser):
    def error(self, message):
        raise ValueError(message)


def main():
    ap = Parser(description='MoPhoto Bridge · 本地摄影助手', allow_abbrev=False)
    ap.add_argument('--root')
    ap.add_argument('--rapidraw')
    ap.add_argument('op', choices=[*variants, 'gui', 'batch', 'check', 'mcp'], nargs='?', default='gui')
    ap.add_argument('files', nargs='*')
    ap.add_argument('--json', action='store_true', help='默认输出 JSON')
    ap.add_argument('--input', help='目录内任务清单，- 从 stdin 读取')
    ap.add_argument('--yes', action='store_true', help='用户确认批量执行')
    ap.add_argument('--progress', action='store_true')
    ap.add_argument('--resume', action='store_true')
    for key in ('rating', 'size', 'columns', 'timeout', 'retries', 'quality'):
        ap.add_argument('--' + key, type=int)
    for key in ('recursive', 'rendered', 'keepMetadata'):
        ap.add_argument('--' + key, action='store_true', default=None)
    for key in ('out', 'expected', 'since', 'until', 'camera', 'lens', 'version'):
        ap.add_argument('--' + key)
    for key in ('set', 'delta', 'labels'):
        ap.add_argument('--' + key, type=parse)
    args = vars(ap.parse_args())
    conf = parse(CONFIG.read_bytes()) if CONFIG.is_file() else {}
    root = args.pop('root') or conf.get('root')
    exe = args.pop('rapidraw') or conf.get('rapidraw') or DEFAULT_RR
    op = args.pop('op')
    if op == 'gui':
        from bridge.gui import launch
        launch(root, exe, CONFIG)
        return
    if op == 'mcp':
        require(root, '请传入 --root')
        from rapidraw_mcp import CliServer, Mcp
        Mcp(CliServer(root, exe)).serve()
        return
    bridge = Bridge(root, exe)
    source, files = args.pop('input'), args.pop('files')
    args.pop('json')
    yes, progress = args.pop('yes'), args.pop('progress')
    resume = args.pop('resume')
    require(not resume or op == 'batch', '--resume 只用于 batch')
    params = {k: v for k, v in args.items() if v is not None}
    if source:
        require(not files and not params, '不能混合清单与命令参数')
        if source == '-':
            raw = sys.stdin.buffer.read(1048577)
        else:
            p = bridge.album.path(source)
            require(p.suffix.lower() == '.json', '需要 JSON 文件')
            with p.open('rb') as f:
                raw = f.read(1048577)
        require(len(raw) <= 1048576, '任务超过 1 MiB')
        plan = parse(raw)
        if op not in ('batch', 'check'):
            plan = dict(version=1, tasks=[dict(plan, op=op)])
    else:
        require(op not in ('batch', 'check'), '请传入 --input')
        if files and op in ('contact-sheet', 'compare'):
            params['files'] = files
        elif files:
            require(len(files) == 1, '批量操作请使用 batch')
            params['file'] = files[0]
        plan = dict(version=1, tasks=[dict(params, op=op)])
    bridge.prepare(plan)
    if op == 'check':
        return dict(ok=True, root=str(bridge.album.root), plan=plan)
    require(op != 'batch' or yes, '请先查看 check 结果，由用户通过 GUI 确认或显式 --yes 执行')
    def report(s):
        print(json.dumps({k: v for k, v in s.items() if k != 'results'}, ensure_ascii=False),
              file=sys.stderr, flush=True)
    result = bridge.run(plan, notify=report if progress else None, resume=resume)
    return result if op == 'batch' else result['results'][0]


if __name__ == '__main__':
    if sys.stdout:
        sys.stdout.reconfigure(encoding='utf-8')
        sys.stderr.reconfigure(encoding='utf-8')
    try:
        reply = main()
    except Exception as exc:
        reply = dict(ok=False, kind=type(exc).__name__, error=str(exc))
    if reply is not None:
        print(json.dumps(reply, ensure_ascii=False))
        sys.exit(0 if reply['ok'] else 1)
