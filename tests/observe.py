#!/usr/bin/env python3
"""Record direct runtime execution in the course guest, one boot per case."""
import base64
from dataclasses import dataclass
import hashlib
import json
from pathlib import Path
import re
import secrets
import subprocess
import sys
import time

from course_session import package
from runtime import Abort, atomic_json, kill_group, run


@dataclass(frozen=True)
class Runtime:
    assets: Path
    kernel: Path
    tap: str = 'agent0'


def digest(path):
    with path.open('rb') as f:
        return hashlib.file_digest(f, 'sha256').hexdigest()


def attempt(runtime, out, app, phase, args, expected_exit, expected_text,
            disk_override=None, server_args=None, sync=False):
    from acceptance import validate_platform

    raw = runtime.assets/app
    work = out/f'{app}-{phase}'
    work.mkdir()
    nonce = secrets.token_hex(16)
    case = f'{app}-{phase}'
    disk = disk_override or work/'runtime.raw'
    if not disk.exists():
        with disk.open('xb') as f: f.truncate(32*1024**2)
        run(['mkfs.ext4','-Fq','-b','4096','-E','root_owner=1000:1000',str(disk)], work/'mkfs.log', cwd=work, start_seconds=20)
    command = ['qemu-system-riscv64', '-machine', 'virt,aia=none', '-accel', 'tcg,thread=multi',
               '-m', '768M', '-smp', '2', '-display', 'none', '-serial', 'stdio', '-monitor', 'none',
               '-nodefaults', '-net', 'none', '-no-reboot', '-global', 'virtio-mmio.force-legacy=false',
               '-kernel', str(runtime.kernel), '-append', f'course_nonce={nonce}' + (' trial_trace=1' if phase.endswith('-trace') else ''),
               '-initrd', 'runtime.request', '-drive', f'if=none,id=data,file={disk},format=raw,cache=writeback',
               '-device', 'virtio-blk-device,drive=data']
    entries = {'case':case.encode(), 'program':raw.read_bytes(), 'argv':b'\0'.join(x.encode() for x in args),
               'env':b'LD_LIBRARY_PATH=/lib\0HOME=/disk/tmp\0PWD=/disk/tests\0PATH=/bin:/usr/bin\0PI_OFFLINE=1\0PI_SKIP_VERSION_CHECK=1\0PI_CODING_AGENT_DIR=/disk/course\0TMPDIR=/disk/tmp\0TERM=dumb\0NO_COLOR=1\0UNDICI_NO_WASM_SIMD=1',
               'program_path':f'/opt/final/bin/{app}'.encode(), 'cwd':b'/disk/tests', 'uid':b'1000', 'gid':b'1000'}
    for lib in sorted((runtime.assets/'gnu').iterdir()):
        entries[f'file:/lib/{lib.name}'] = lib.read_bytes()
    if (runtime.assets/'sh').exists():
        entries['file:/bin/sh'] = (runtime.assets/'sh').read_bytes()
        entries['file:/bin/cat'] = entries['file:/bin/sh']
    if server_args and "--final-versions" in server_args:
        from course_session import load_resource
        resources = runtime.assets.parent
        entries['file:/bin/busybox'] = load_resource(resources, 'bin/busybox')
        entries['file:/bin/sqlite3'] = load_resource(resources, 'bin/sqlite3')
        entries['file:/bin/nginx'] = load_resource(resources, 'bin/nginx')
    if server_args:
        run(['qemu-system-riscv64','-machine','virt,aia=none,dumpdtb=agent.dtb','-nodefaults',
             '-m','768M','-smp','2','-display','none'], work/'dtb.log', cwd=work, start_seconds=15)
        parent = subprocess.check_output(['fdtget','-t','u','agent.dtb','/soc/virtio_mmio@10008000',
                                          'interrupt-parent'],cwd=work,timeout=5).strip()
        if not parent.isdigit():
            raise ValueError('invalid PLIC handle')
        entries['plic'] = parent
        command.extend(['-netdev',f'tap,id=agent,ifname={runtime.tap},script=no,downscript=no',
                        '-device','virtio-net-device,netdev=agent,mac=02:00:00:00:05:02'])
    if sync:
        command = ['strace', '-qq', '-f', '-yy', '-e', 'trace=fsync,fdatasync',
                   '-o', 'host-sync.log', *command]
    package(work/'runtime.request', entries)
    result = {'app':app, 'phase':phase, 'status':'failed', 'app_sha256':digest(raw), 'qemu_command':command,
              'kernel_sha256':digest(runtime.kernel), 'request_sha256':digest(work/'runtime.request'),
              'disk_before_sha256':digest(disk)}
    server = None
    try:
        if server_args:
            with (work/'http.log').open('wb') as stream:
                server = subprocess.Popen([sys.executable, '-E', *server_args], start_new_session=True,
                                          stdin=subprocess.DEVNULL, stdout=stream, stderr=stream)
            if server_args[0].endswith('model.py'):
                until = time.monotonic() + 4
                while 'model ready' not in (work/'http.log').read_text().splitlines():
                    if server.poll() is not None or time.monotonic() >= until:
                        raise Abort('environment_error', '确定性模型服务未能监听隔离 TAP')
                    time.sleep(0.04)
        raw_lines = run(command,work/'guest.log',cwd=work,start_seconds=50,run_seconds=45,
                        boot=lambda line: line == 'FINAL boot cpus=2')
        validate_platform(raw_lines, 2)
        prefix = f'COURSE {nonce} {case} '
        records = [i for i, line in enumerate(raw_lines) if line.startswith('COURSE ')]
        if len(records) != 2:
            raise ValueError('missing unique current course begin and result records')
        first, last = records
        if (raw_lines[first] != prefix+'begin' or not raw_lines[last].startswith(prefix)
                or raw_lines.index('FINAL poweroff') <= last):
            raise ValueError('unexpected nonce, case, or result order')
        result['outcome'] = raw_lines[last][len(prefix):]
        result['output'] = [x for x in raw_lines[first+1:last] if not x.startswith('TRIAL ')]
        if result['outcome'] == 'load_error Unsupported' and not any(
                line.startswith('TRIAL ELF loaded interpreter=') for line in raw_lines[first+1:last]):
            result['status'] = 'not_implemented'
        if result['outcome'] == 'blocked PT_TLS' and app == 'threads':
            from course_session import elf_headers
            if 7 in elf_headers(raw.read_bytes()):
                result['status'] = 'not_implemented'
        if result['outcome'] == f'exit {expected_exit}' and (expected_text is None or any(re.fullmatch(expected_text,t) for t in result['output'])):
            if sync:
                trace = (work/'host-sync.log').read_text()
                calls = re.findall(r'(?:fsync|fdatasync)\(.*<[^>]*' + re.escape(disk.name)
                                   + r'>\)\s+= 0', trace)
                if not calls:
                    raise ValueError('no successful host sync on the guest disk')
                result['host_disk_sync_calls'] = len(calls)
            if server_args:
                flow, = [m.groups() for line in raw_lines if (m:=re.fullmatch(r'TRIAL ipv4 virtio-net rx=(\d+) tx=(\d+) stop=\d+',line))]
                if min(map(int,flow)) <= 0:
                    raise ValueError('missing VirtIO-net traffic')
                observed = (work/'http.log').read_text().splitlines()
                if server_args[0].endswith('model.py'):
                    posts = [json.loads(line) for line in observed if line.startswith('{')]
                    if [m['stage'] for m in posts] != list(range(7 if '--final-versions' in server_args else 4)) or any(m['token'] != server_args[-1] for m in posts):
                        raise ValueError('incomplete model protocol')
                    result['model_steps'] = posts
                elif not all(f'guest {path} {server_args[-1]}' in observed for path in ('stream','error','hang')):
                    raise ValueError('missing external requests from TAP')
                result['tap_packets'] = list(map(int,flow))
            if app == 'threads':
                traces = [m for line in raw_lines if (m := re.fullmatch(
                    r'TRIAL users cpu0_steps=(\d+) cpu1_steps=(\d+) cpu1_tids=\[([0-9, ]*)\]', line))]
                if len(traces) != 1:
                    raise ValueError('missing unique CPU execution record')
                cpu0, cpu1, ids = traces[0].groups()
                tids = [int(tid) for tid in ids.split(',') if tid.strip()]
                marker, = [m for line in result['output'] if (m := re.fullmatch(expected_text, line))]
                workers = list(map(int, marker.groups()))
                if min(int(cpu0), int(cpu1)) <= 0 or not set(tids).intersection(workers) or len(set(workers)) != 2:
                    raise ValueError('no validated pthread trace on the secondary CPU')
                result['user_harts'] = {'cpu0_steps':int(cpu0), 'cpu1_steps':int(cpu1), 'cpu1_tids':tids,
                                        'worker_tids':workers}
            result['status'] = 'passed'
        else:
            result['reason'] = 'actual exit or output mismatch'
    except Abort as e:
        result.update(status=e.status,reason=str(e))
    except (OSError, ValueError, StopIteration) as e:
        result.update(reason=repr(e))
    finally:
        if server is not None:
            kill_group(server, lambda message: print(message,flush=True))
            server.wait(timeout=2)
    result['disk_after_sha256'] = digest(disk)
    atomic_json(work/'result.json',result)
    print(app,phase,result['status'],result.get('outcome'),flush=True)
    return result['status'] == 'passed'


def assistant(runtime, out, model, trace=False, fault=None, official=False, final_versions=False):
    token = secrets.token_hex(16)
    seed = out/'seed'
    (seed/'course').mkdir(parents=True)
    (seed/'tests').mkdir()
    (seed/'tmp').mkdir()
    if fault != 'missing-file':
        (seed/'tests/seed.txt').write_text(f'seed:{token}\n')
    port = 8088 if fault == 'unreachable-model' else 8087
    (seed/'course/models.json').write_text(json.dumps({'providers': {'course': {
        'baseUrl':f'http://192.0.2.1:{port}/v1', 'api':'openai-completions', 'apiKey':'course-local-placeholder',
        'models':[{'id':'classroom','contextWindow':32000,'maxTokens':4096}]}}}))
    (seed/'course/settings.json').write_text(json.dumps({'shellPath':'/bin/sh','retry':{'enabled':False}}))
    if official:
        (seed/'npm').mkdir()
        run(['tar', '-xzf', '/mnt/input/picode-npm.tgz', '-C', str(seed/'npm')],
            out/'npm.log', cwd=out, start_seconds=45)
    disk=out/'assistant.raw'
    with disk.open('xb') as f: f.truncate((360 if official else 32)*1024**2)
    run(['mkfs.ext4','-Fq','-b','4096','-E','root_owner=1000:1000','-d',str(seed),str(disk)], out/'assistant-mkfs.log', cwd=out, start_seconds=25)
    owners = out / 'assistant-owners.txt'
    paths = ('course', 'tests', 'tmp', 'course/models.json', 'course/settings.json', 'tests/seed.txt')
    owners.write_text(''.join(f'set_inode_field /{item} uid 1000\nset_inode_field /{item} gid 1000\n'
                              for item in paths if (seed/item).exists()))
    run(['debugfs', '-w', '-f', str(owners), str(disk)], out/'assistant-owners.log', cwd=out, start_seconds=15)
    args=['pi-rs','-p','--mode','json','--offline','--no-extensions','--approve','--model','course/classroom',
          '--tools','read,write,bash','--session','/disk/course/session.jsonl',f'Perform the supplied course check. challenge:{token}']
    program = 'node' if official else 'pi-rs'
    if official:
        args = ['node', '--jitless', '--wasm-jitless',
                '/disk/npm/node_modules/@earendil-works/pi-coding-agent/dist/bundle/cli.js',
                *[arg for arg in args[1:] if arg != '--offline']]
    phase='assistant-trace' if trace else 'assistant'
    result = {'app':'pi-official' if official else 'pi-rs','status':'failed','token':token}
    model_args = [str(model), *(['--final-versions'] if final_versions else []), token]
    passed = attempt(runtime, out, program, phase, args, 0, None, disk, model_args, sync=True)
    main_result = json.loads((out/f'{program}-{phase}'/'result.json').read_text())
    if not passed:
        result.update(status=main_result['status'], reason=main_result.get('reason'),
                      outcome=main_result.get('outcome'))
        atomic_json(out/'assistant-result.json',result)
        return result
    if official:
        result.update(status='not_verified', reason='session recovery requires official Pi export adapter')
        atomic_json(out/'assistant-result.json',result)
        return result
    def file(relative):
        return subprocess.check_output(['debugfs','-R',f'cat /{relative}',str(disk)],timeout=8,stderr=subprocess.DEVNULL)
    result.update({key: main_result[key] for key in ('app_sha256', 'kernel_sha256', 'model_steps', 'tap_packets',
                                                    'host_disk_sync_calls')})
    result['write_disk_sha256'] = digest(disk)
    original = file('course/session.jsonl')
    if file('tests/result.txt') == f'written:{token}\n'.encode() and file('tests/child.txt') == f'child:{token}\n'.encode() and original:
        session = [json.loads(line) for line in original.splitlines()]
        tools = [entry['message'] for entry in session if entry.get('message', {}).get('role') == 'toolResult']
        from model import version_result
        expected_tools = ['read', 'write', 'bash'] + (['bash'] * 3 if final_versions else [])
        if ([tool['toolName'] for tool in tools] != expected_tools
                or any(tool['isError'] for tool in tools)
                or tools[2]['content'] != [{'type':'text', 'text':f'seed:{token}\n'}]
                or session[-1]['message']['content'] != [{'type':'text', 'text':f'verified:{token}'}]):
            result['reason'] = 'tool and final results do not match this run'
            atomic_json(out/'assistant-result.json',result)
            return result
        if final_versions:
            if not all(version_result(tool['content'][0]['text'], index) for index, tool in enumerate(tools[3:])):
                result['reason'] = 'guest 版本命令的 stdout、stderr 或退出状态不符'
                atomic_json(out/'assistant-result.json',result)
                return result
            result['version_tools'] = [tool['content'][0]['text'] for tool in tools[3:]]
        exported = attempt(runtime, out,'pi-rs','assistant-recover',['pi-rs','--export','/disk/course/session.jsonl',
                           '/disk/course/restored.html'],0,None,disk)
        reboot = json.loads((out/'pi-rs-assistant-recover/result.json').read_text())
        result['reboot_disk_sha256'] = reboot['disk_before_sha256']
        if exported:
            record, = re.findall(rb'<script id="session-data" type="application/json">([A-Za-z0-9+/=]+)</script>',
                                 file('course/restored.html'))
            restored = json.loads(base64.b64decode(record, validate=True))
            if (restored['header'] == session[0] and restored['entries'] == session[1:]
                    and restored['leafId'] == session[-1]['id']
                    and file('tests/result.txt') == f'written:{token}\n'.encode()
                    and file('tests/child.txt') == f'child:{token}\n'.encode()
                    and result['write_disk_sha256'] == reboot['disk_before_sha256'] == main_result['disk_after_sha256']):
                result['status'] = 'passed'
                result['recovered_entries'] = len(restored['entries'])
    for source, target in [('tests/result.txt','result.txt'),('tests/child.txt','child.txt'),
                           ('course/session.jsonl','session.jsonl'),('course/restored.html','restored.html')]:
        (out/target).write_bytes(file(source))
    atomic_json(out/'assistant-result.json',result)
    return result


def threads(runtime, out):
    mask = (1 << 64) - 1

    def work(seed):
        for iteration in range(20_000):
            seed = (((seed ^ (seed >> 27)) * 0x2545f4914f6cdd1d) + iteration) & mask
        return seed

    seed = secrets.randbits(64)
    answer = (work(seed) + work(seed ^ mask)) & mask
    attempt(runtime, out, 'threads', 'check', ['threads', f'{seed:016x}'], 0,
            rf'threads:{seed:016x}:{answer:016x}:([1-9]\d*):([1-9]\d*)')
    return json.loads((out/'threads-check/result.json').read_text())


def main():
    assets = Path(sys.argv[1])
    mode, stage = sys.argv[2:4]
    out = Path(sys.argv[4]).resolve()
    out.mkdir()
    kernel = Path.cwd()/'target/riscv64imac-unknown-none-elf/release/ostd-final-starter'
    runtime = Runtime(assets, kernel)
    if stage == 'threads':
        return threads(runtime, out)['status'] != 'passed'
    if stage == 'official':
        return assistant(runtime, out, Path('/mnt/input/model.py'), official=True)['status'] != 'passed'
    if stage == 'assistant-negative':
        results = {}
        for fault in ('missing-file', 'unreachable-model'):
            branch = out/fault
            branch.mkdir()
            results[fault] = assistant(runtime, branch, Path('/mnt/input/model.py'), fault=fault)
        atomic_json(out/'negative-result.json', results)
        return int(any(r['status'] != 'failed' or r.get('outcome') != 'exit 1' for r in results.values()))
    for app, version in [('node',r'v26\.4\.0'),('pi-rs',r'(?:pi-rs|pi|Pi(?:-rs)?) ?v?0\.1\.1|0\.1\.1')]:
        if not (assets/app).is_file(): continue
        runtime_flags = ['--jitless', '--wasm-jitless'] if 'jitless' in stage and app == 'node' else []
        if not attempt(runtime,out,app,'version',[app,*runtime_flags,'--version'],0,version):
            if mode == 'ostd':
                attempt(runtime,out,app,'version-trace',[app,*runtime_flags,'--version'],0,version)
            continue
        if app == 'pi-rs' and stage.startswith('assistant'):
            fault = stage.removeprefix('assistant-') if stage in {
                'assistant-missing-file', 'assistant-unreachable-model'} else None
            status = assistant(runtime, out, Path("/mnt/input/model.py"),
                               trace=stage.endswith("-trace"), fault=fault)["status"]
            return status != "passed"
        if app != 'node':
            continue
        if stage.startswith('files'):
            script = Path('/mnt/input/node-files.js').read_text().strip()
            tok = secrets.token_hex(16)
            disk = out/'node-persistence.raw'
            if attempt(runtime,out,app,'write-trace' if stage.endswith('trace') else 'write',[app,*runtime_flags,'-e',script,tok,'write'],0,f'files-and-child:{tok}',disk):
                attempt(runtime,out,app,'read',[app,*runtime_flags,'-e',script,tok,'read'],0,f'recovered:{tok}',disk)
            continue
        if stage.startswith('http'):
            script = Path('/mnt/input/node-http.js').read_text().strip()
            tok = secrets.token_hex(16)
            attempt(runtime,out,app,'http',[app,*runtime_flags,'-e',script,tok],0,f'http-and-errors:{tok}',
                    server_args=['/mnt/input/http-probe.py',tok])
            continue
        if not stage.startswith('js'):
            continue
        for failure in (False,True):
            tok=secrets.token_hex(12)
            values=[secrets.randbelow(900) for _ in range(5)]
            inp={'token':tok,'values':values,'fail':failure}
            text = f'course-exception {tok}' if failure else json.dumps({'token':tok[::-1],'total':sum(values)},separators=(',', ':'))
            attempt(runtime,out,app,'js-error' if failure else 'js',
                    [app,*runtime_flags,'-e',(Path('/mnt/input/js-probe.js').read_text()).strip(),json.dumps(inp,separators=(',',':'))],
                    23 if failure else 0,re.escape(text))
            if not failure and mode == 'ostd':
                attempt(runtime,out,app,'js-trace',
                        [app,*runtime_flags,'-e',(Path('/mnt/input/js-probe.js').read_text()).strip(),json.dumps(inp,separators=(',',':'))],
                        0,re.escape(text))
    return 0


if __name__ == '__main__':
    sys.exit(main())
