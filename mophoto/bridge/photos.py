from contextlib import closing
import math
import os
from pathlib import Path
import sqlite3

from PIL import Image, ImageDraw, ImageFont, ImageOps, ImageStat

from .storage import TYPES, read_side, require, sha, digest, publish_image, regular


def info(album, p):
    import exifread
    raw, data = read_side(album.side(p))
    is_raw = p.suffix.lower() == '.nef'
    with p.open('rb') as f:
        tags = exifread.process_file(f, details=is_raw, extract_thumbnail=False)
    exif = {k.split(' ', 1)[-1]: str(v) for k, v in tags.items()
            if k.startswith(('EXIF ', 'Image ')) and len(str(v)) < 200
            and not any(word in k for word in ('MakerNote', 'UserComment', 'Tag 0x'))}
    combined = {**(data.get('exif') or {}), **exif}
    width, height = combined.get('ExifImageWidth'), combined.get('ExifImageLength')
    if is_raw:
        width = height = 0
        for key in tags:
            if key.endswith(' SubfileType') and str(tags[key]) == 'Full-resolution Image':
                prefix = key[:-len(' SubfileType')]
                try:
                    width = int(str(tags[prefix + ' ImageWidth']))
                    height = int(str(tags[prefix + ' ImageLength']))
                except (KeyError, ValueError):
                    continue
                break
    else:
        with Image.open(p, formats=['JPEG']) as im:
            width, height = im.size
    return dict(file=album.rel(p), bytes=p.stat().st_size, width=int(width or 0), height=int(height or 0),
                taken=combined.get('DateTimeOriginal'), camera=combined.get('Model'),
                lens=combined.get('LensModel'), exif=exif, rating=data.get('rating', 0),
                tags=data.get('tags') or [], sidecar=raw is not None,
                edited=raw is not None and bool(data.get('adjustments')),
                revision=sha(raw))


def matches(row, filters):
    date = (row['taken'] or '')[:10].replace(':', '-')
    return (all(filters.get(k, '').casefold() in (row[k] or '').casefold() for k in ('camera', 'lens'))
            and ('rating' not in filters or row['rating'] == filters['rating'])
            and ('since' not in filters or date >= filters['since'])
            and ('until' not in filters or date and date <= filters['until']))


def scan(album, task, control):
    rows, errors = [], []
    for base, dirs, names in os.walk(album.root):
        dirs[:] = sorted(d for d in dirs if task.get('recursive') and d.lower() != '.mophoto'
                         and not (Path(base)/d).is_symlink() and not (Path(base)/d).is_junction())
        for name in sorted(names):
            if Path(name).suffix.lower() not in TYPES:
                continue
            control.check()
            key = album.rel(Path(base)/name)
            try:
                row = info(album, album.photo(key))
                row.pop('exif')
                if matches(row, task):
                    rows.append(row)
            except Exception as exc:
                errors.append(dict(file=key, error=str(exc)))
    return dict(items=rows, errors=errors)


def catalog(album, task):
    db = Path(os.environ['APPDATA']) / 'io.github.CyberTimon.RapidRAW/library/index.db'
    sql = """SELECT r.mount_path,d.rel_path,f.name,i.copy_tag,i.capture_time AS taken,
        i.model AS camera,i.lens,i.rating,i.label,i.keywords,i.edited
        FROM images i JOIN files f USING(file_id) JOIN dirs d USING(dir_id)
        JOIN roots r USING(root_id) WHERE lower(i.ext) IN ('jpg','jpeg','nef','.jpg','.jpeg','.nef')
        AND r.network=0"""
    items = []
    with closing(sqlite3.connect(regular(db).as_uri() + '?mode=ro', uri=True)) as con:
        con.execute('PRAGMA query_only=ON')
        con.row_factory = sqlite3.Row
        for record in con.execute(sql):
            row = dict(record)
            p = Path(row.pop('mount_path')) / row.pop('rel_path') / row.pop('name')
            if p.is_relative_to(album.root) and '..' not in p.parts and matches(row, task):
                row['file'] = album.rel(p)
                items.append(row)
    return dict(items=items)


def thumb(path, edge):
    with Image.open(path) as im:
        im.draft('RGB', (edge, edge))
        im.thumbnail((edge, edge), Image.Resampling.LANCZOS)
        return ImageOps.exif_transpose(im).convert('RGB')


def verify(p, expected=None, fmt='jpeg'):
    if fmt == 'jpeg':
        with p.open('rb') as f:
            f.seek(-2, 2)
            require(f.read() == b'\xff\xd9', 'JPEG 末尾不完整')
    with Image.open(p) as im:
        im.load()
        require(not expected or im.size == tuple(expected), f'尺寸异常 {im.size} / {expected}')
        im.thumbnail((240, 240))
        stats = ImageStat.Stat(im.convert('RGB'))
        require(max(stats.stddev) > .1, '渲染疑似空白')
    with Image.open(p) as im:
        return dict(width=im.width, height=im.height, sha256=digest(p),
                    mean_rgb=[round(x, 2) for x in stats.mean], bytes=p.stat().st_size)


def finish(album, dest, tmp, expected=None):
    result = verify(tmp, expected)
    publish_image(tmp, album.path(album.rel(dest)))
    return dict(out=album.rel(dest), **result)


def save(album, dest, im, temp):
    name = temp/'sheet.jpg'
    im.save(name, quality=93, subsampling=0)
    return finish(album, dest, name, im.size)


def sheet(album, task, get_thumb, dest, temp, control):
    compare = task['op'] == 'compare'
    paths = [album.photo(x) for x in task['files']]
    n = len(paths)
    labels = task.get('labels', [p.name for p in paths])
    require(len(labels) == n, '标题数量不符')
    cols = min(n, 2 if compare and n == 4 else min(4, n) if compare else task.get('columns', 4))
    edge = task.get('size', 920 if compare else 300)
    pad, bar = (16, 52) if compare else (9, 36)
    tile = edge + pad
    rows = math.ceil(n / cols)
    height = edge
    if compare:
        images = [get_thumb(p, edge) for p in paths]
        tile = max(i.width for i in images) + pad
        height = max(i.height for i in images)
    canvas = Image.new('RGB', (cols*tile+pad, rows*(height+bar+pad)+pad), '#14181d')
    d = ImageDraw.Draw(canvas)
    try:
        font = ImageFont.truetype('msyh.ttc', 22 if compare else 15)
    except OSError:
        font = ImageFont.load_default(16)
    for i, p in enumerate(paths):
        control.check()
        im = images[i] if compare else get_thumb(p, edge)
        x, y = (i % cols)*tile+pad, (i // cols)*(height+bar+pad)+pad
        canvas.paste(im, (x+(tile-pad-im.width)//2, y+(height-im.height)//2))
        d.text((x, y+height+9), f'{i+1:02}', fill='#8ce0c1', font=font)
        s = labels[i].replace('\n', ' ')
        while s and d.textlength(s, font) > tile-pad-50:
            s = s[:-1]
        d.text((x+42, y+height+9), s, fill='#eef0f5', font=font)
    return dict(order=task['files'], **save(album, dest, canvas, temp))
