"""Local stdio MCP adapter for the RapidRAW MoPhoto branch. Python 3.12+."""
import argparse
import json
import os
from pathlib import Path
import sys
import time
import uuid

LIMITS = {k: (-100, 100) for k in
          'contrast highlights shadows whites blacks temperature tint vibrance saturation clarity dehaze vignetteAmount'.split()}
LIMITS.update(exposure=(-5, 5), grainAmount=(0, 100))
PATCH = dict(type='object', additionalProperties=False, minProperties=1,
             properties={k: dict(type='number', minimum=a, maximum=b) for k, (a, b) in LIMITS.items()})
VERSION = dict(type='string', format='uuid')


def tool(action, description, **properties):
    return dict(name='rapidraw_'+action, description=description, inputSchema=dict(
        type='object', properties=properties, additionalProperties=False, required=list(properties)))


TOOLS = [
    tool('current', 'Read the connected photo name, enabled numeric controls and revision.'),
    tool('adjust', 'Propose absolute control values. Requires approval in RapidRAW.',
         revision=VERSION, adjustments=PATCH),
    tool('compare', 'Toggle the connected photo’s before/after view.', revision=VERSION),
]


def safe(p):
    if p.is_symlink() or p.is_junction() or (p.exists() and
            (getattr(p.stat(), 'st_file_attributes', 0) & 1024 or
             p.is_file() and p.stat().st_nlink > 1)):
        raise ValueError('Links are forbidden')
    return p


def exchange(root, name, args):
    spec = next(t for t in TOOLS if t['name'] == name)
    if type(args) is not dict or set(args) != set(spec['inputSchema']['required']):
        raise ValueError('Invalid tool arguments')
    if 'revision' in args:
        uuid.UUID(args['revision'])
    if 'adjustments' in args:
        values = args['adjustments']
        if not isinstance(values, dict) or not values:
            raise ValueError('Expected adjustments')
        for k,v in values.items():
            if k not in LIMITS or type(v) not in (int, float) or not LIMITS[k][0] <= v <= LIMITS[k][1]:
                raise ValueError('Invalid control or range')
    folder = safe(root/'.mophoto')
    folder.mkdir(exist_ok=True)
    token = str(uuid.uuid4())
    request = folder/'live.request.json'
    reply = folder/f'live.{token}.json'
    temp = folder/f'{token}.tmp'
    timeout = 90 if 'adjustments' in args else 8
    packet = dict(id=token, expires=int((time.time()+timeout)*1000), action=name[9:], **args)
    with temp.open('x', encoding='utf8') as f:
        json.dump(packet, f, allow_nan=False)
    try:
        if os.name == 'nt':
            os.rename(temp, request)
        else:
            os.link(temp, request)
    finally:
        temp.unlink(missing_ok=True)
    deadline = time.monotonic()+timeout+1
    try:
        while time.monotonic() < deadline:
            if safe(reply).is_file():
                with reply.open('rb') as f:
                    data = json.loads(f.read(8193))
                reply.unlink()
                return data
            time.sleep(.12)
        raise TimeoutError('No reply. Check the photo folder and MoPhoto connection. Read current before retrying.')
    finally:
        if safe(request).is_file():
            try:
                with request.open('rb') as f:
                    own = json.loads(f.read(8193)).get('id') == token
                if own:
                    request.unlink(missing_ok=True)
            except FileNotFoundError:
                pass


def handle(root, req):
    method = req['method']
    params = req.get('params', {})
    if method == 'initialize':
        v = params.get('protocolVersion')
        return dict(protocolVersion=v if v in ('2024-11-05','2025-03-26','2025-06-18','2025-11-25') else '2025-06-18',
                    capabilities={'tools': {}}, serverInfo=dict(name='rapidraw-mophoto', version='0.1.0'))
    if method == 'ping':
        return {}
    if method == 'tools/list':
        return dict(tools=TOOLS)
    if method == 'tools/call':
        try:
            data = exchange(root, params['name'], params.get('arguments', {}))
        except Exception as exc:
            data = dict(error=str(exc) or 'Invalid tool')
        return dict(isError='error' in data, content=[dict(type='text', text=json.dumps(data, ensure_ascii=False))])
    raise KeyError(method)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('--root', required=True)
    path = parser.parse_args().root
    if path.startswith(('\\\\','//')) or not Path(path).is_absolute():
        parser.error('Use an absolute local directory')
    root = Path(path).resolve(strict=True)
    if not root.is_dir():
        parser.error('Photo directory required')
    for line in sys.stdin.buffer:
        reply = dict(jsonrpc='2.0', id=None)
        try:
            req = json.loads(line)
            if 'id' not in req:
                continue
            reply['id'] = req['id']
            reply['result'] = handle(root, req)
        except Exception as exc:
            reply['error'] = dict(code=-32601 if isinstance(exc, KeyError) else -32600, message=str(exc))
        print(json.dumps(reply), flush=True)


if __name__ == '__main__':
    main()
