"""This module is the source of truth for task.schema.json."""
import json
from functools import lru_cache

from .storage import require


def obj(props, required=(), **extra):
    return dict(type='object', properties=props, additionalProperties=False,
                required=list(required), minProperties=1, **extra)


def num(low, high, kind='number'):
    return dict(type=kind, minimum=low, maximum=high)


def array(item, low, high):
    return dict(type='array', items=item, minItems=low, maxItems=high)


def integer(low, high):
    return num(low, high, 'integer')


def group(keys, spec):
    return dict.fromkeys(keys.split(), spec)


signed, positive = num(-100, 100), num(0, 100)
scalars = dict(group('contrast highlights shadows whites blacks temperature tint vibrance '
                     'saturation clarity dehaze vignetteAmount', signed),
               exposure=num(-5, 5), grainAmount=positive, grainSize=positive, grainRoughness=positive)
point = obj(group('x y', num(0, 255)), ['x', 'y'])
wheel = obj(dict(hue=num(0, 360), saturation=positive, luminance=signed))
patch = obj(dict(scalars,
                 curves=obj(group('red green blue luma', array(point, 2, 32))),
                 hsl=obj(group('reds oranges yellows greens aquas blues purples magentas',
                               obj(group('hue saturation luminance', signed)))),
                 colorGrading=obj(dict(group('global shadows midtones highlights', wheel),
                                       blending=positive, balance=signed)),
                 whiteBalance=obj(dict(temperature=num(2000, 50000), tint=num(-150, 150)),
                                  ['temperature', 'tint'])))
edits = dict(set=patch, delta=obj({k: num(-200, 200) for k in scalars}))
path = dict(type='string', minLength=1, maxLength=1024,
            pattern=r'^(?!.*(?:^|[\\/])(?:\.{1,2}|\.mophoto)(?:[\\/]|$))[^\\/:*?"<>|\x00-\x1f]+(?:[\\/][^\\/:*?"<>|\x00-\x1f]+)*$')
expected = dict(type='string', pattern='^(missing|[a-f0-9]{64})$')
files = array(path, 1, 120)
size = integer(64, 4096)
filters = dict(camera=path, lens=dict(type='string', maxLength=250), rating=integer(0, 5),
               since=dict(type='string', pattern=r'^\d{4}-\d{2}-\d{2}$'),
               until=dict(type='string', pattern=r'^\d{4}-\d{2}-\d{2}$'))
variants = {}


def op(name, required='', **fields):
    props = dict(op={'const': name}, **fields)
    variants[name] = obj(props, ['op'] + required.split())


for name in ['info', 'history', 'get-edits']:
    op(name, 'file', file=path)
op('scan', recursive={'type': 'boolean'}, **filters)
op('catalog', **filters)
op('status')
op('rate', 'file rating', file=path, rating=integer(0, 5), expected=expected)
op('apply-edits', 'file', file=path, expected=expected, **edits)
variants['apply-edits']['anyOf'] = [{'required': [k]} for k in edits]
op('rollback', 'file', file=path, version=dict(type='string', maxLength=110), expected=expected)
op('export', 'file out', file=path, out=path, expected=expected, quality=integer(1, 100), keepMetadata={'type': 'boolean'},
   format={'enum': ['jpeg', 'png', 'tiff', 'webp']},
   colorSpace={'enum': ['srgb', 'display-p3', 'adobe-rgb', 'prophoto-rgb', 'rec2020']},
   tiffBitDepth={'enum': [8, 16]}, timeout=integer(1, 1800), retries=integer(0, 3), size=size, **edits)
op('preview', 'file out', file=path, out=path, size=size, rendered={'type': 'boolean'})
op('contact-sheet', 'files out', files=files, out=path, columns=integer(1, 8), size=integer(96, 600))
op('compare', 'files out', files=array(path, 2, 8), out=path,
   labels=array(dict(type='string', maxLength=36), 2, 8), size=integer(200, 1600))
schema = obj(dict(version={'const': 1}, tasks=array({'oneOf': list(variants.values())}, 1, 500)),
             ['version', 'tasks'])
schema['$schema'] = 'https://json-schema.org/draft/2020-12/schema'


@lru_cache
def validator(name):
    from jsonschema import Draft202012Validator
    return Draft202012Validator(patch if name == 'patch' else variants[name])


def check(name, value):
    for error in validator(name).iter_errors(value):
        raise ValueError(f'{name} {error.json_path}: {error.message[:250]}')


def validate_patch(value):
    if value:
        check('patch', value)


def validate(plan):
    require(isinstance(plan, dict) and set(plan) == {'version', 'tasks'} and
            type(plan['version']) is int and plan['version'] == 1 and
            isinstance(plan['tasks'], list) and 1 <= len(plan['tasks']) <= 500, '任务清单结构错误')
    for t in plan['tasks']:
        require(isinstance(t, dict) and isinstance(t.get('op'), str) and t['op'] in variants,
                '非白名单操作')
        check(t['op'], t)
        require(all(type(v) is int for k, v in t.items()
                    if k in ('rating', 'size', 'quality', 'columns', 'timeout', 'retries')), '需要整数')
    return plan['tasks']


if __name__ == '__main__':
    from pathlib import Path
    Path('task.schema.json').write_text(json.dumps(schema, ensure_ascii=False, indent=2),
                                        encoding='utf-8')
