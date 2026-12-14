"""Static verification of rust_preview.control() negative-control anchors.

PR-tier CI runs compiled negative controls only for tests whose owned sources
changed, so refactors can silently break string anchors in other preview tests.
This module statically checks every resolved rust_preview.control(),
rust_preview.build(edits=...), dependency_control_batch(), and check_controls()
edit across tests/*.py, skipping dynamic expressions to avoid false positives.
"""
import ast
from pathlib import Path
import sys

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / 'tools'))
import firmware_host_build as host_build

_UNKNOWN = object()
_CONTROL_EXTS = ('.rs', '.c', '.cpp', '.h', '.hpp', '.toml', '.json', '.bin')


class _Choices:
    """Alternative edit lists from a conditional expression, verified independently."""

    def __init__(self, *options):
        self.options = options


def _bind_target(target, value, env, names=None):
    if isinstance(target, ast.Name):
        env[target.id] = value
        if names is not None:
            names.add(target.id)
    elif isinstance(target, (ast.Tuple, ast.List)) and isinstance(value, (tuple, list)) and len(target.elts) == len(value):
        for item, val in zip(target.elts, value):
            _bind_target(item, val, env, names)


def _is_triple_builder(fnode):
    """True for small local helpers that only assign and return a 3-tuple edit."""
    has_return = False
    for stmt in fnode.body:
        if isinstance(stmt, ast.Expr) and isinstance(stmt.value, ast.Constant) and isinstance(stmt.value.value, str):
            continue
        if isinstance(stmt, ast.Assign):
            continue
        if isinstance(stmt, ast.Return) and isinstance(stmt.value, ast.Tuple) and len(stmt.value.elts) == 3:
            has_return = True
            continue
        return False
    return has_return


def _resolve_expr(node, env, builders):
    if isinstance(node, ast.Constant):
        return node.value
    if isinstance(node, ast.Name):
        return env.get(node.id, _UNKNOWN)
    if isinstance(node, ast.Subscript):
        base, idx = _resolve_expr(node.value, env, builders), _resolve_expr(node.slice, env, builders)
        try:
            return base[idx] if base is not _UNKNOWN and idx is not _UNKNOWN else _UNKNOWN
        except (KeyError, IndexError, TypeError):
            return _UNKNOWN
    if isinstance(node, ast.BinOp) and isinstance(node.op, ast.Add):
        left, right = _resolve_expr(node.left, env, builders), _resolve_expr(node.right, env, builders)
        return left + right if left is not _UNKNOWN and right is not _UNKNOWN and type(left) is type(right) else _UNKNOWN
    if isinstance(node, (ast.Tuple, ast.List)):
        items = []
        for elem in node.elts:
            if isinstance(elem, ast.Starred):
                val = _resolve_expr(elem.value, env, builders)
                items.extend(val) if isinstance(val, (list, tuple)) else items.append(_UNKNOWN)
            else:
                items.append(_resolve_expr(elem, env, builders))
        return tuple(items) if isinstance(node, ast.Tuple) else items
    if isinstance(node, ast.Dict):
        return {rk: _resolve_expr(v, env, builders) for k, v in zip(node.keys, node.values)
                if k is not None and (rk := _resolve_expr(k, env, builders)) is not _UNKNOWN}
    if isinstance(node, ast.JoinedStr):
        parts = []
        for v in node.values:
            if isinstance(v, ast.Constant) and isinstance(v.value, str):
                parts.append(v.value)
            elif (isinstance(v, ast.FormattedValue) and v.format_spec is None and v.conversion == -1
                  and (val := _resolve_expr(v.value, env, builders)) is not _UNKNOWN):
                parts.append(str(val))
            else:
                return _UNKNOWN
        return ''.join(parts)
    if isinstance(node, ast.IfExp):
        return _Choices(_resolve_expr(node.body, env, builders), _resolve_expr(node.orelse, env, builders))
    if isinstance(node, ast.Call):
        return _resolve_call(node, env, builders)
    return _UNKNOWN


def _resolve_call(node, env, builders):
    if isinstance(node.func, ast.Attribute):
        attr = node.func.attr
        if attr == 'encode' and not node.args:
            val = _resolve_expr(node.func.value, env, builders)
            return val.encode() if isinstance(val, str) else _UNKNOWN
        if attr == 'fromhex' and isinstance(node.func.value, ast.Name) and node.func.value.id == 'bytes' and len(node.args) == 1:
            val = _resolve_expr(node.args[0], env, builders)
            if isinstance(val, str):
                try:
                    return bytes.fromhex(val)
                except ValueError:
                    return _UNKNOWN
            return _UNKNOWN
        if attr == 'get' and len(node.args) in (1, 2):
            base = _resolve_expr(node.func.value, env, builders)
            key = _resolve_expr(node.args[0], env, builders)
            default = _resolve_expr(node.args[1], env, builders) if len(node.args) == 2 else None
            return base.get(key, default) if isinstance(base, dict) and key is not _UNKNOWN else _UNKNOWN
        if attr in ('values', 'items') and not node.args:
            base = _resolve_expr(node.func.value, env, builders)
            return list(getattr(base, attr)()) if isinstance(base, dict) else _UNKNOWN
    if isinstance(node.func, ast.Name):
        fn_id = node.func.id
        if fn_id in ('tuple', 'list') and len(node.args) == 1:
            arg = node.args[0]
            if isinstance(arg, ast.GeneratorExp) and len(arg.generators) == 2:
                g0, g1 = arg.generators
                it0 = _resolve_expr(g0.iter, env, builders)
                if isinstance(it0, (list, tuple)):
                    out = []
                    for v0 in it0:
                        e0 = dict(env)
                        _bind_target(g0.target, v0, e0)
                        it1 = _resolve_expr(g1.iter, e0, builders)
                        if isinstance(it1, (list, tuple)):
                            for v1 in it1:
                                e1 = dict(e0)
                                _bind_target(g1.target, v1, e1)
                                out.append(_resolve_expr(arg.elt, e1, builders))
                    return tuple(out) if fn_id == 'tuple' else out
            val = _resolve_expr(arg, env, builders)
            if isinstance(val, (list, tuple)):
                return tuple(val) if fn_id == 'tuple' else list(val)
        if fn_id in builders:
            fnode = builders[fn_id]
            arg_names = [a.arg for a in fnode.args.args]
            if len(node.args) <= len(arg_names):
                fenv = dict(env)
                for aname, anode in zip(arg_names, node.args):
                    fenv[aname] = _resolve_expr(anode, env, builders)
                for kw in node.keywords:
                    if kw.arg:
                        fenv[kw.arg] = _resolve_expr(kw.value, env, builders)
                for stmt in fnode.body:
                    if isinstance(stmt, ast.Assign):
                        val = _resolve_expr(stmt.value, fenv, builders)
                        for t in stmt.targets:
                            _bind_target(t, val, fenv)
                    elif isinstance(stmt, ast.Return) and stmt.value is not None:
                        return _resolve_expr(stmt.value, fenv, builders)
    return _UNKNOWN


def _is_edit_triple(obj):
    return (isinstance(obj, tuple) and len(obj) == 3
            and isinstance(obj[0], str) and obj[0].endswith(_CONTROL_EXTS)
            and isinstance(obj[1], (str, bytes))
            and (isinstance(obj[2], (str, bytes)) or obj[2] is _UNKNOWN))


def _iter_edit_batches(obj, *, individual=False):
    """Yield each sequential list of edit 3-tuples encoded in `obj`."""
    if isinstance(obj, _Choices):
        for option in obj.options:
            yield from _iter_edit_batches(option, individual=individual)
    elif _is_edit_triple(obj):
        yield [obj]
    elif isinstance(obj, (list, tuple)):
        if not individual and obj and all(_is_edit_triple(x) for x in obj):
            yield list(obj)
        else:
            for item in obj:
                yield from _iter_edit_batches(item, individual=individual)
    elif isinstance(obj, dict):
        for val in obj.values():
            yield from _iter_edit_batches(val, individual=individual)


def _eval_condition(test, env, builders):
    if isinstance(test, ast.Compare) and len(test.ops) == 1 and len(test.comparators) == 1:
        op = test.ops[0]
        if isinstance(op, (ast.Is, ast.IsNot, ast.Eq, ast.NotEq)):
            left, right = _resolve_expr(test.left, env, builders), _resolve_expr(test.comparators[0], env, builders)
            if left is not _UNKNOWN and right is not _UNKNOWN:
                return (left == right) if isinstance(op, (ast.Is, ast.Eq)) else (left != right)
    return None


def _load_target_source(kind, rel_name, repo_root, cache):
    key = (kind, rel_name)
    if key not in cache:
        if kind == 'firmware':
            path = repo_root / 'rust/firmware' / rel_name
            if not path.is_file():
                cache[key] = None
            else:
                raw = path.read_text()
                if '/' not in rel_name:
                    text = host_build._module_paths(raw, path.parent / path.stem)
                    text = host_build._includes(host_build.resolve_paths(text, path.parent), path.parent)
                else:
                    text = host_build.resolve_paths(raw, path.parent)
                cache[key] = text
        else:
            path = repo_root / 'rust' / rel_name
            cache[key] = path.read_bytes() if path.is_file() else None
    return cache[key]


def _extract_file_controls(path):
    """Collect static (lineno, kind, batch) calls to rust_preview.control in `path`."""
    tree = ast.parse(path.read_text(), filename=str(path))
    mod_env, funcs, mod_builders = {}, {}, {}
    for node in tree.body:
        if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef)):
            mod_env[node.name] = f'<fn:{node.name}>'
            funcs[node.name] = node
            if _is_triple_builder(node):
                mod_builders[node.name] = node
    for _ in range(2):
        for node in tree.body:
            if isinstance(node, ast.Assign):
                val = _resolve_expr(node.value, mod_env, mod_builders)
                if val is not _UNKNOWN:
                    for t in node.targets:
                        _bind_target(t, val, mod_env)
    for node in tree.body:
        if isinstance(node, ast.ImportFrom) and node.module and (mod_path := path.parent / f'{node.module}.py').is_file():
            sub_env = {}
            for mn in ast.parse(mod_path.read_text(), filename=str(mod_path)).body:
                if isinstance(mn, ast.Assign) and (val := _resolve_expr(mn.value, sub_env, {})) is not _UNKNOWN:
                    for mt in mn.targets:
                        _bind_target(mt, val, sub_env)
            for alias in node.names:
                if alias.name in sub_env:
                    mod_env[alias.asname or alias.name] = sub_env[alias.name]

    wrappers = {}
    for fname, fnode in funcs.items():
        arg_names = [a.arg for a in fnode.args.args]
        kwonly = [a.arg for a in fnode.args.kwonlyargs]
        for sub in ast.walk(fnode):
            if (isinstance(sub, ast.Call) and isinstance(sub.func, ast.Attribute)
                    and sub.func.attr == 'control' and isinstance(sub.func.value, ast.Name)
                    and sub.func.value.id == 'rust_preview'):
                e_arg = sub.args[0] if sub.args else next((kw.value for kw in sub.keywords if kw.arg == 'edits'), None)
                d_arg = next((kw.value for kw in sub.keywords if kw.arg == 'dependencies'), None)
                e_param = e_arg.id if isinstance(e_arg, ast.Name) and e_arg.id in arg_names else None
                d_param = d_arg.id if isinstance(d_arg, ast.Name) and (d_arg.id in arg_names or d_arg.id in kwonly) else None
                if e_param or d_param:
                    wrappers[fname] = ('direct', arg_names, e_param, d_param)
                elif fnode.args.vararg:
                    wrappers[fname] = ('vararg', fnode.args.vararg.arg, None, None)

    batches = []

    def record(lineno, kind, val, *, individual=False):
        if val is not _UNKNOWN and val not in ([], (), None):
            for batch in _iter_edit_batches(val, individual=individual):
                batches.append((lineno, kind, batch))

    def inspect_call(node, env, batch_builders, builders):
        fn = node.func
        if isinstance(fn, ast.Name) and fn.id in wrappers:
            mode, a, b, c = wrappers[fn.id]
            if mode == 'direct':
                bound = {**dict(zip(a, node.args)), **{kw.arg: kw.value for kw in node.keywords if kw.arg}}
                for kind, pname in (('firmware', b), ('dependency', c)):
                    if pname and pname in bound:
                        record(node.lineno, kind, _resolve_expr(bound[pname], env, builders))
            else:
                for arg in node.args:
                    record(node.lineno, 'firmware', _resolve_expr(arg, env, builders))
            return
        if isinstance(fn, ast.Name) and fn.id == 'check_controls' and len(node.args) == 1:
            # preview_reader_wake_support.check_controls runs each edit individually.
            record(node.lineno, 'firmware', _resolve_expr(node.args[0], env, builders), individual=True)
            return
        is_control = (
            (isinstance(fn, ast.Attribute) and fn.attr == 'control'
             and isinstance(fn.value, ast.Name) and fn.value.id == 'rust_preview')
            or (isinstance(fn, ast.Attribute) and fn.attr == 'build'
                and isinstance(fn.value, ast.Name) and fn.value.id == 'rust_preview'
                and (node.args or any(kw.arg == 'edits' for kw in node.keywords)))
            or (isinstance(fn, ast.Name) and fn.id in batch_builders)
        )
        if not is_control:
            return
        e_arg = node.args[0] if node.args else next((kw.value for kw in node.keywords if kw.arg == 'edits'), None)
        d_arg = next((kw.value for kw in node.keywords if kw.arg == 'dependencies'), None)
        if e_arg is not None:
            record(node.lineno, 'firmware', _resolve_expr(e_arg, env, builders))
        if d_arg is not None:
            record(node.lineno, 'dependency', _resolve_expr(d_arg, env, builders))

    def scan_expr(expr, env, batch_builders, builders):
        for n in ast.walk(expr):
            if isinstance(n, ast.Call):
                inspect_call(n, env, batch_builders, builders)

    def walk_body(stmts, parent_env, batch_builders, local_builders, loop_vars):
        env, lbuilders = dict(parent_env), dict(local_builders)
        builders = {**mod_builders, **lbuilders}
        for stmt in stmts:
            if isinstance(stmt, ast.Assign):
                scan_expr(stmt.value, env, batch_builders, builders)
                val = _resolve_expr(stmt.value, env, builders)
                for t in stmt.targets:
                    _bind_target(t, val, env)
            elif isinstance(stmt, (ast.FunctionDef, ast.AsyncFunctionDef)):
                if _is_triple_builder(stmt):
                    lbuilders[stmt.name] = builders[stmt.name] = stmt
                walk_body(stmt.body, env, batch_builders, lbuilders, loop_vars)
            elif isinstance(stmt, ast.ClassDef):
                walk_body(stmt.body, env, batch_builders, lbuilders, loop_vars)
            elif isinstance(stmt, ast.For):
                scan_expr(stmt.iter, env, batch_builders, builders)
                iter_val = _resolve_expr(stmt.iter, env, builders)
                if isinstance(iter_val, (list, tuple, dict)):
                    for item in (iter_val.keys() if isinstance(iter_val, dict) else iter_val):
                        loop_env, new_vars = dict(env), set(loop_vars)
                        _bind_target(stmt.target, item, loop_env, new_vars)
                        walk_body(stmt.body, loop_env, batch_builders, lbuilders, new_vars)
                else:
                    walk_body(stmt.body, env, batch_builders, lbuilders, loop_vars)
                walk_body(stmt.orelse, env, batch_builders, lbuilders, loop_vars)
            elif isinstance(stmt, (ast.With, ast.AsyncWith)):
                bb = set(batch_builders)
                for item in stmt.items:
                    scan_expr(item.context_expr, env, batch_builders, builders)
                    ce = item.context_expr
                    if (isinstance(ce, ast.Call) and isinstance(ce.func, ast.Attribute)
                            and ce.func.attr == 'dependency_control_batch'
                            and isinstance(item.optional_vars, ast.Name)):
                        bb.add(item.optional_vars.id)
                walk_body(stmt.body, env, bb, lbuilders, loop_vars)
            elif isinstance(stmt, ast.If):
                scan_expr(stmt.test, env, batch_builders, builders)
                cond = _eval_condition(stmt.test, env, builders)
                if cond is True:
                    walk_body(stmt.body, env, batch_builders, lbuilders, loop_vars)
                elif cond is False:
                    walk_body(stmt.orelse, env, batch_builders, lbuilders, loop_vars)
                elif not (loop_vars & {n.id for n in ast.walk(stmt.test) if isinstance(n, ast.Name)}):
                    walk_body(stmt.body, env, batch_builders, lbuilders, loop_vars)
                    walk_body(stmt.orelse, env, batch_builders, lbuilders, loop_vars)
            elif isinstance(stmt, ast.Try):
                for block in (stmt.body, *(h.body for h in stmt.handlers), stmt.orelse, stmt.finalbody):
                    walk_body(block, env, batch_builders, lbuilders, loop_vars)
            else:
                scan_expr(stmt, env, batch_builders, builders)

    walk_body(tree.body, mod_env, set(), {}, set())
    return batches


def check_preview_control_anchors(repo_root=ROOT):
    """Verify every statically resolved rust_preview.control anchor occurs once."""
    cache, failures, checked = {}, [], 0
    for path in sorted((repo_root / 'tests').glob('*.py')):
        if path.name in ('rust_preview_control_test.py', 'preview_reader_wake_support.py',
                         'preview_control_anchors.py'):
            continue
        src = path.read_text()
        if not any(k in src for k in ('rust_preview.control', 'dependency_control_batch',
                                      'rust_preview.build', 'check_controls(')):
            continue
        seen = set()
        for lineno, kind, batch in _extract_file_controls(path):
            sig = (kind, tuple((n, o, None if r is _UNKNOWN else r) for n, o, r in batch))
            if sig in seen:
                continue
            seen.add(sig)
            state = {}
            for rel_name, old, new in batch:
                if rel_name not in state:
                    base = _load_target_source(kind, rel_name, repo_root, cache)
                    if base is None:
                        failures.append(f'{path.name}:{lineno} [{kind}] {rel_name}: missing target file')
                        state[rel_name] = _UNKNOWN
                        continue
                    state[rel_name] = base
                current = state[rel_name]
                if current is _UNKNOWN:
                    continue
                if kind == 'dependency':
                    needle = old.encode() if isinstance(old, str) else old
                    repl = new if new is _UNKNOWN else (new.encode() if isinstance(new, str) else new)
                else:
                    if not isinstance(old, str):
                        state[rel_name] = _UNKNOWN
                        continue
                    needle, repl = old, new if isinstance(new, str) else _UNKNOWN
                checked += 1
                count = current.count(needle)
                if count != 1:
                    preview = repr(old)
                    if len(preview) > 90:
                        preview = preview[:87] + '...'
                    failures.append(f'{path.name}:{lineno} [{kind}] {rel_name}: expected 1 match, found {count} for {preview}')
                    state[rel_name] = _UNKNOWN
                else:
                    state[rel_name] = _UNKNOWN if repl is _UNKNOWN else current.replace(needle, repl)
    return checked, failures
