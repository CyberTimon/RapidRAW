"""Only a user-configured RapidRAW executable can be launched."""
from pathlib import Path
import os
import shutil
import subprocess
import tempfile
import threading
import time

from PIL import Image

from . import photos, VERSION
from .storage import (Album, adjust, atomic, encode, exclusive, mutate, parse, read_side,
                      regular, require, sha, versions)
from .schema import validate

DEFAULT_RR = r'E:\RapidRAW\RapidRAW.exe'
WRITES = {'apply-edits', 'rate', 'rollback'}


class Cancelled(Exception):
    pass


class Control:
    def __init__(self):
        self.paused = threading.Event()
        self.cancel = threading.Event()

    def check(self):
        while self.paused.is_set() and not self.cancel.wait(.15):
            pass
        if self.cancel.is_set():
            raise Cancelled('已取消')


def call_rr(exe, src, out, task, control):
    require(exe.is_absolute() and exe.name.lower() == 'rapidraw.exe' and regular(exe).is_file()
            and not str(exe).startswith('\\\\'), '请配置本地 RapidRAW.exe')
    fmt = task.get('format', 'jpeg')
    args = [str(exe), 'export', str(src), '--output', str(out), '--format', fmt,
            '--color-space', task.get('colorSpace', 'srgb'), '--quality', str(task.get('quality', 90)),
            '--on-conflict', 'skip']
    if fmt == 'tiff':
        args += ['--tiff-bit-depth', str(task.get('tiffBitDepth', 8))]
    if task.get('keepMetadata'):
        args.append('--keep-metadata')
    start = time.monotonic()
    with subprocess.Popen(args, shell=False, cwd=exe.parent, stdin=subprocess.DEVNULL,
                          stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                          creationflags=getattr(subprocess, 'CREATE_NO_WINDOW', 0)) as proc:
        try:
            while True:
                if control.cancel.is_set():
                    raise Cancelled('已取消导出')
                if time.monotonic()-start >= task.get('timeout', 180):
                    raise TimeoutError('RapidRAW 超时')
                try:
                    log = proc.communicate(timeout=.25)[0].decode('utf8', 'replace')
                    break
                except subprocess.TimeoutExpired:
                    continue
        finally:
            if proc.poll() is None:
                proc.kill()
                proc.communicate()
            proc.wait()
        if proc.returncode:
            hint = '请从本机普通用户桌面启动 Bridge。' if 'PluginInitialization' in log else ''
            raise RuntimeError(f'{hint}RapidRAW exit {proc.returncode} {log[-900:]}')


def local_only(value):
    if isinstance(value, list):
        for v in value:
            local_only(v)
    elif isinstance(value, dict):
        for key, v in value.items():
            require(not (key.lower().endswith(('path', 'url', 'filename')) and v),
                    f'暂不允许外部资源 {key}')
            local_only(v)


def dimensions(p, adj):
    if p.suffix.lower() == '.nef' or any(adj.get(k) for k in
            ['crop', 'rotation', 'aiUpscaleEnabled', 'transformRotate', 'transformVertical',
             'transformHorizontal']) or (adj.get('guidedPerspective') or {}).get('enabled'):
        return None
    with Image.open(p, formats=['JPEG']) as im:
        swapped = im.getexif().get(274, 1) in (5, 6, 7, 8)
        return im.size[::-1] if swapped ^ bool(adj.get('orientationSteps', 0) % 2) else im.size


def render(album, exe, photo, task, temp, control):
    folder = Path(tempfile.mkdtemp(dir=temp))
    src = folder/('source' + photo.suffix)
    raw, data = read_side(album.side(photo))
    require(sha(raw) == task.get('expected', sha(raw)), '参数版本已变化')
    if task.get('set') or task.get('delta'):
        raw = encode(adjust(data, task))
    adj = data.get('adjustments') or {}
    local_only(adj)
    if raw is not None:
        src.with_name(src.name+'.rrdata').write_bytes(raw)
    shutil.copyfile(photo, src)
    expected = dimensions(src, adj)
    failures = []
    for attempt in range(task.get('retries', 1)+1):
        control.check()
        extension = {'jpeg': 'jpg', 'png': 'png', 'tiff': 'tif', 'webp': 'webp'}[task.get('format', 'jpeg')]
        output = folder/f'export-{attempt}.{extension}'
        try:
            call_rr(exe, src, output, task, control)
            control.check()
            info = photos.verify(output, expected, task.get('format', 'jpeg'))
            return output, dict(info, attempts=attempt+1, previous_errors=failures,
                                sidecar_sha256=sha(raw), dimension_checked=bool(expected))
        except (TimeoutError, OSError, RuntimeError, ValueError) as exc:
            failures.append(str(exc))
            if attempt == task.get('retries', 1):
                raise RuntimeError(' | '.join(failures)) from exc


class Bridge:
    def __init__(self, root, exe=DEFAULT_RR):
        self.album = Album(root)
        self.exe = Path(exe)

    def prepare(self, plan):
        tasks = validate(plan)
        for t in tasks:
            for k in ['file', 'out']:
                if k in t:
                    self.album.path(t[k])
            for name in t.get('files', []):
                self.album.path(name)
            if 'out' in t:
                fmt = t.get('format', 'jpeg') if t['op'] == 'export' else 'jpeg'
                extensions = {'jpeg': {'.jpg', '.jpeg'}, 'png': {'.png'},
                              'tiff': {'.tif', '.tiff'}, 'webp': {'.webp'}}
                require(Path(t['out']).suffix.lower() in extensions[fmt],
                        f'输出扩展名与格式 {fmt} 不符')
                require(not ('size' in t and t['op'] == 'export' and fmt != 'jpeg'),
                        '带 size 的小图导出仅支持 JPEG')
        return tasks

    def execute(self, t, control):
        a, op = self.album, t['op']
        control.check()
        if op == 'status':
            path = a.state('last.json')
            return dict(version=VERSION, root=str(a.root), rapidraw=str(self.exe),
                        installed=self.exe.is_file(), last=parse(path.read_bytes()) if path.exists() else None)
        if op == 'scan':
            return photos.scan(a, t, control)
        if op == 'catalog':
            return photos.catalog(a, t)
        if op in WRITES:
            return mutate(a, t)
        p = a.photo(t['file']) if 'file' in t else None
        if op == 'history':
            return dict(versions=versions(a, p))
        if op == 'info':
            return photos.info(a, p)
        if op == 'get-edits':
            raw, data = read_side(a.side(p))
            return dict(revision=sha(raw), data=data)
        dest = a.out(t['out'])
        with tempfile.TemporaryDirectory(dir=dest.parent, prefix='.mophoto-') as directory:
            temp = Path(directory)

            def quick(photo, edge):
                control.check()
                if photo.suffix.lower() == '.nef':
                    with tempfile.TemporaryDirectory(dir=temp) as tmp:
                        result, _ = render(a, self.exe, photo, {}, tmp, control)
                        return photos.thumb(result, edge)
                return photos.thumb(photo, edge)

            if op in ('contact-sheet', 'compare'):
                return photos.sheet(a, t, quick, dest, temp, control)
            if op == 'preview' and not t.get('rendered'):
                return photos.save(a, dest, quick(p, t.get('size', 1024)), temp)
            result, stats = render(a, self.exe, p, t, temp, control)
            if op == 'preview' or 'size' in t:
                stats.update(photos.save(a, dest, photos.thumb(result, t.get('size', 1024)), temp))
            else:
                from .storage import publish_image
                publish_image(result, a.path(t['out']))
                stats['out'] = a.rel(dest)
            return stats

    def run(self, plan, control=None, notify=None, resume=False):
        tasks = self.prepare(plan)
        control = control or Control()
        results = []
        status = dict(total=len(tasks), done=0, state='running', results=results,
                      plan_hash=sha(encode(plan)))
        record = len(tasks) > 1 or tasks[0]['op'] in WRITES | {'export','preview','compare','contact-sheet'}
        a = self.album

        def report():
            if record:
                slim = [{k: v for k, v in row.items() if k != 'data'} |
                        {'out': row.get('data', {}).get('out')} for row in results]
                atomic(a.state('last.json'), encode(dict(status, results=slim, updated=time.time())))
            if notify:
                notify(status.copy())

        def loop():
            if resume:
                saved = parse(a.state('last.json').read_bytes())
                require(saved.get('plan_hash') == status['plan_hash'] and
                        saved.get('state') in ('cancelled', 'failed'), '仅能恢复上次失败或取消的相同清单')
                count = saved['done']
                require(type(count) is int and 0 <= count < len(tasks), '无效恢复位置')
                for t in tasks[:count]:
                    if 'out' in t:
                        photos.verify(a.photo(t['out']))
                    results.append(dict(ok=True, op=t['op'], skipped=True, data={'out': t.get('out')}))
                status['done'] = count
            for i in range(status['done'], len(tasks)):
                t = tasks[i]
                status.update(index=i+1, op=t['op'])
                report()
                try:
                    result = self.execute(t, control)
                    results.append(dict(ok=True, op=t['op'], data=result))
                except Cancelled as exc:
                    status.update(state='cancelled', error=str(exc))
                    break
                except Exception as exc:
                    results.append(dict(ok=False, op=t['op'], error=str(exc), kind=type(exc).__name__))
                    status.update(state='failed', error=str(exc))
                    break
                status['done'] += 1
            else:
                status['state'] = 'complete'
            status['ok'] = status['state'] == 'complete'
            report()
            return status

        if record:
            with exclusive(a.state('batch.lock')):
                return loop()
        return loop()
