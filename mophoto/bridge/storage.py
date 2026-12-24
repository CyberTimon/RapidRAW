import contextlib
from copy import deepcopy
import hashlib
import json
import os
from pathlib import Path, PureWindowsPath
import re
import tempfile
import time
import uuid

TYPES = {'.jpg', '.jpeg', '.nef'}
DEFAULT_ADJUSTMENTS = json.loads(Path(__file__).with_name('defaultAdjustments.json').read_text(encoding='utf8'))


def require(condition, message):
    if not condition:
        raise ValueError(message)


def parse(raw):
    def pairs(items):
        d = dict(items)
        require(len(items) == len(d), "JSON 有重复键")
        return d
    data = json.loads(raw, object_pairs_hook=pairs)
    json.dumps(data, allow_nan=False)
    return data


def encode(value):
    return (json.dumps(value, ensure_ascii=False, indent=2, allow_nan=False) + '\n').encode()


def sha(raw):
    return hashlib.sha256(raw).hexdigest() if raw is not None else 'missing'


def digest(path):
    with path.open('rb') as f:
        return hashlib.file_digest(f, 'sha256').hexdigest()


def regular(p):
    if p.is_symlink() or p.is_junction() or (p.exists() and (
            p.stat().st_nlink > 1 and p.is_file() or
            getattr(p.stat(), 'st_file_attributes', 0) & 1024)):
        raise ValueError(f"拒绝链接或重解析点 {p.name}")
    return p


class Album:
    def __init__(self, root):
        require(root and not str(root).startswith(('\\\\', '//')), "请先指定本地授权目录")
        self.root = Path(root).resolve(strict=True)
        require(self.root.is_dir(), '授权目录不存在')

    def path(self, name, internal=False):
        require(isinstance(name, str) and name, '需要相对路径')
        pieces = name.replace('\\', '/').split('/')
        p = self.root
        for part in pieces:
            require(part and not part.endswith((' ', '.')) and
                    not re.search(r'[<>:"|?*\x00-\x1f]', part)
                    and not PureWindowsPath(part).is_reserved()
                    and (internal or part.lower() != '.mophoto'), f'禁止路径 {name}')
            p = regular(p / part)
        require(p.resolve().is_relative_to(self.root), '路径超出授权目录')
        return p

    def rel(self, p):
        return p.relative_to(self.root).as_posix()

    def photo(self, name):
        p = self.path(name)
        require(p.suffix.lower() in TYPES and p.is_file(), f'照片无效 {name}')
        return p

    def out(self, name):
        p = self.path(name)
        require(p.suffix.lower() in ('.jpg', '.jpeg', '.png', '.tif', '.tiff', '.webp'),
                '输出仅限 JPEG、PNG、TIFF 或 WebP')
        if p.exists():
            raise FileExistsError(f'已有文件，拒绝覆盖 {name}')
        p.parent.mkdir(exist_ok=True, parents=True)
        return self.path(name)

    def state(self, name):
        return self.path('.mophoto/' + name, True)

    def side(self, photo):
        return self.path(self.rel(photo) + '.rrdata')

    def history_dir(self, photo):
        return self.state('history/' + sha(os.path.normcase(self.rel(photo)).encode()))


def publish(temp, dest):
    if os.name == 'nt':
        os.rename(temp, dest)
    else:
        os.link(temp, dest)
        os.unlink(temp)


def publish_image(temp, dest):
    import shutil
    fd, name = tempfile.mkstemp(dir=dest.parent, suffix='.tmp')
    try:
        with os.fdopen(fd, 'wb') as target, Path(temp).open('rb') as src:
            shutil.copyfileobj(src, target)
            target.flush()
            os.fsync(target.fileno())
        require(digest(temp) == digest(Path(name)), '输出文件校验失败')
        publish(name, dest)
    finally:
        Path(name).unlink(missing_ok=True)


def atomic(path, raw, before=None, create=False):
    path.parent.mkdir(parents=True, exist_ok=True)
    fd, name = tempfile.mkstemp(dir=path.parent, suffix='.tmp')
    try:
        with os.fdopen(fd, 'wb') as f:
            f.write(raw)
            f.flush()
            os.fsync(f.fileno())
        if before:
            before()
        (publish if create else os.replace)(name, path)
    finally:
        Path(name).unlink(missing_ok=True)


@contextlib.contextmanager
def exclusive(lock):
    lock.parent.mkdir(parents=True, exist_ok=True)
    with regular(lock).open('a+b') as f:
        f.seek(0)
        if os.name == 'nt':
            import msvcrt
            msvcrt.locking(f.fileno(), msvcrt.LK_NBLCK, 1)
        else:
            import fcntl
            fcntl.flock(f, fcntl.LOCK_EX | fcntl.LOCK_NB)
        yield


def read_side(path):
    if not regular(path).exists():
        return None, dict(version=1, rating=0, tags=None, adjustments=deepcopy(DEFAULT_ADJUSTMENTS))
    require(path.is_file() and path.stat().st_size <= 64 * 1024**2, '参数文件过大或非法')
    raw = path.read_bytes()
    data = parse(raw)
    require(isinstance(data, dict) and data.get('version', 1) == 1 and
            isinstance(data.get('adjustments'), (dict, type(None))), '不支持的 rrdata 版本或结构')
    return raw, data


def merge(base, patch, delta=False):
    for k, v in patch.items():
        if isinstance(v, dict):
            merge(base.setdefault(k, {}), v, delta)
        else:
            base[k] = base.get(k, 0) + v if delta else v


def adjust(data, task):
    from .schema import validate_patch
    if not data.get('adjustments'):
        data['adjustments'] = {}
    a = data['adjustments']
    patch, inc = task.get('set', {}), task.get('delta', {})
    touched = patch.keys() | inc.keys()
    require(not (patch.keys() & inc.keys()), 'set 与 delta 不能重复')
    if 'whiteBalance' in touched:
        require(not touched & {'temperature', 'tint'}, '不可混合两种白平衡模式')
        a.update(temperature=0, tint=0)
    elif touched & {'temperature', 'tint'} and a.get('whiteBalance') is not None:
        require({'temperature', 'tint'} <= patch.keys(), '从 Kelvin 切换须同时指定相对色温和色调')
        a['whiteBalance'] = None
    if 'curves' in touched:
        require(a.get('curveMode', 'point') == 'point', '请先切换为点曲线')
        a['curveMode'] = 'point'
        for points in patch['curves'].values():
            require(all(i['x'] < j['x'] for i, j in zip(points, points[1:])), '曲线 x 必须递增')
    merge(a, patch)
    merge(a, inc, True)
    validate_patch({k: a[k] for k in inc})
    groups = dict(temperature='whiteBalance', tint='whiteBalance', vibrance='colorPresence',
                  saturation='colorPresence', hsl='colorMixer', clarity='presence', dehaze='presence',
                  whiteBalance='whiteBalance', colorGrading='colorGrading', curves='curves')
    for k in touched:
        tool = groups.get(k, 'grain' if k.startswith('grain') else 'vignette' if k.startswith('vignette') else 'basic')
        require((a.get('activeTools') or {}).get(tool, True), f'请先在 RapidRAW 开启 {tool}')
    return data


def versions(album, p):
    folder = album.history_dir(p)
    return sorted([v.name for v in folder.glob('*.bak') if re.fullmatch(
        r'\d+-[0-9a-f]{8}-(?:missing|[a-f0-9]{64})\.bak', v.name)], reverse=True)


def mutate(album, task):
    p = album.photo(task['file'])
    folder = album.history_dir(p)
    with exclusive(folder / 'lock'):
        side = album.side(p)
        raw, data = read_side(side)
        initial = sha(raw)

        def check():
            current = sha(read_side(album.side(p))[0])
            require(current == initial == task.get('expected', initial), '参数冲突，请重新读取并确认')

        check()
        if task['op'] == 'rollback':
            ids = versions(album, p)
            require(ids, '暂无备份')
            v = task.get('version', ids[0])
            require(v in ids, '无此版本')
            target = regular(folder / v).read_bytes()
            if v.endswith('-missing.bak'):
                require(not target, '备份异常')
                target = None
            require(v.endswith('-' + sha(target) + '.bak'), '备份校验失败')
        else:
            if task['op'] == 'rate':
                data['rating'] = task['rating']
            else:
                adjust(data, task)
            target = encode(data)
        if target == raw:
            return dict(revision=initial, changed=False)
        vid = f'{time.time_ns()}-{uuid.uuid4().hex[:8]}-{initial}.bak'
        atomic(folder / vid, raw or b'', create=True)
        if target is None:
            check()
            side.unlink()
        else:
            atomic(side, target, check, create=raw is None)
        require(sha(read_side(side)[0]) == sha(target), '写入后检测到冲突，备份已保留')
        return dict(file=task['file'], backup=vid, revision=sha(target), changed=True)
