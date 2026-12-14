"""Static fail-closed verification of rust_preview.control() negative-control anchors.

PR-tier CI runs compiled negative controls only for tests whose owned sources
changed, so refactors can silently break string anchors in other preview tests.
This module interprocedurally resolves every rust_preview.control(),
rust_preview.build(edits=...), dependency_control_batch() builder, local or
imported wrapper, forwarded builder parameter, and functools.partial alias
across tests/*.py. Every call must either resolve to concrete edit tuples (each
matching its target source exactly once) or appear in DYNAMIC_ALLOWLIST; any
unresolvable control call fails closed with a file:line diagnostic.
"""
import ast
from collections import namedtuple
import operator
from pathlib import Path
import sys

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / 'tools'))
import firmware_host_build as host_build

_UNKNOWN, _MISSING, _DYNAMIC_REPL = object(), object(), object()
_RUST_PREVIEW, _PARTIAL_CTOR, _BATCH_CTOR = object(), object(), object()
_CONTROL_EXTS = ('.rs', '.c', '.cpp', '.h', '.hpp', '.toml', '.json', '.bin')

# Files skipped from scanning: this checker and the harness unit tests
# (which build synthetic controls against temporary scratch directories).
SKIPPED_TEST_FILES = frozenset({'preview_control_anchors.py', 'rust_preview_control_test.py'})
# Explicit (filename, lineno) allowlist for genuinely dynamic non-static
# control calls. Empty today because every preview test resolves statically.
DYNAMIC_ALLOWLIST = frozenset()

_Choices = namedtuple('_Choices', ('options',))
_Sink = namedtuple('_Sink', ('kind',))
_ModuleRef = namedtuple('_ModuleRef', ('path',))
_Partial = namedtuple('_Partial', ('target', 'args', 'kwargs'))
_SINK_CONTROL, _SINK_BUILD, _SINK_BATCH = _Sink('control'), _Sink('build'), _Sink('batch')
_RP_ATTRS = {'control': _SINK_CONTROL, 'build': _SINK_BUILD, 'dependency_control_batch': _BATCH_CTOR}
_CMP_OPS = {
    ast.Is: operator.eq, ast.Eq: operator.eq,
    ast.IsNot: operator.ne, ast.NotEq: operator.ne,
    ast.In: lambda a, b: a in b, ast.NotIn: lambda a, b: a not in b,
}


class _Func:
    __slots__ = ('path', 'node', 'closure')

    def __init__(self, path, node, closure=None):
        self.path, self.node, self.closure = path, node, closure

    def __eq__(self, other):
        return isinstance(other, _Func) and self.path == other.path and self.node is other.node

    def __hash__(self):
        return hash((self.path, self.node.lineno, self.node.col_offset))


def _make_choices(left, right):
    opts = []
    for val in (left, right):
        for item in (val.options if isinstance(val, _Choices) else (val,)):
            if not any(item is x or (item is not _UNKNOWN and x is not _UNKNOWN and item == x) for x in opts):
                opts.append(item)
    return opts[0] if len(opts) == 1 else _Choices(tuple(opts))


def _bind_target(target, value, env):
    if isinstance(target, ast.Name):
        env[target.id] = value
    elif isinstance(target, (ast.Tuple, ast.List)):
        star = next((i for i, e in enumerate(target.elts) if isinstance(e, ast.Starred)), None)
        if isinstance(value, (tuple, list)):
            if star is None and len(target.elts) == len(value):
                for item, val in zip(target.elts, value):
                    _bind_target(item, val, env)
                return
            if star is not None and len(value) >= len(target.elts) - 1:
                after = len(target.elts) - star - 1
                mid = list(value[star:len(value) - after if after else None])
                pairs = (*zip(target.elts[:star], value[:star]), (target.elts[star].value, mid),
                         *(zip(target.elts[star + 1:], value[-after:]) if after else ()))
                for item, val in pairs:
                    _bind_target(item, val, env)
                return
        for item in target.elts:
            _bind_target(item.value if isinstance(item, ast.Starred) else item, _UNKNOWN, env)


def _is_main_guard(stmt):
    return (isinstance(stmt, ast.If) and isinstance(stmt.test, ast.Compare) and len(stmt.test.ops) == 1
            and isinstance(stmt.test.ops[0], ast.Eq) and len(stmt.test.comparators) == 1
            and isinstance(stmt.test.left, ast.Name) and stmt.test.left.id == '__name__'
            and isinstance(stmt.test.comparators[0], ast.Constant) and stmt.test.comparators[0].value == '__main__')

def _always_exits(stmts):
    return bool(stmts) and isinstance(stmts[-1], (ast.Return, ast.Raise, ast.Break, ast.Continue))

def _is_pure_value_builder(fnode):
    if isinstance(fnode, ast.Lambda):
        return False
    ok = lambda s: (isinstance(s, ast.Assign) or (isinstance(s, ast.Return) and s.value is not None)
                    or (isinstance(s, ast.Expr) and isinstance(s.value, ast.Constant) and isinstance(s.value.value, str)))
    return all(ok(s) for s in fnode.body) and any(isinstance(s, ast.Return) for s in fnode.body)

def _param_names(fnode):
    return ({a.arg for a in fnode.args.args + fnode.args.kwonlyargs}
            | {x.arg for x in (fnode.args.vararg, fnode.args.kwarg) if x})

def _call_uses_param(call_node, params):
    if not params:
        return False
    exprs = ([call_node.args[0]] if call_node.args else []) + [
        kw.value for kw in call_node.keywords if kw.arg in (None, 'edits', 'dependencies')]
    return any(isinstance(n, ast.Name) and n.id in params for e in exprs for n in ast.walk(e))

def _is_build_with_edits(call):
    return call is None or bool(call.args) or any(kw.arg in (None, 'edits') for kw in call.keywords)


def _load_target_source(kind, rel_name, repo_root, cache):
    key = (kind, rel_name)
    if key not in cache:
        path = repo_root / ('rust/firmware' if kind == 'firmware' else 'rust') / rel_name
        if not path.is_file():
            cache[key] = None
        elif kind != 'firmware':
            cache[key] = path.read_bytes()
        else:
            raw = path.read_text()
            if '/' not in rel_name:
                text = host_build._module_paths(raw, path.parent / path.stem)
                text = host_build._includes(host_build.resolve_paths(text, path.parent), path.parent)
            else:
                text = host_build.resolve_paths(raw, path.parent)
            cache[key] = text
    return cache[key]


class _Analyzer:
    """Interprocedural static extractor for preview negative-control calls."""

    def __init__(self, repo_root, allowlist=DYNAMIC_ALLOWLIST):
        self.tests_dir = (repo_root / 'tests').resolve()
        self.allowlist = allowlist
        self.modules, self.loading, self.sink_cache = {}, set(), {}
        self.visited_funcs, self.call_stack = set(), set()
        self.batches, self.unresolved = [], []

    def _apply_import(self, node, env):
        if isinstance(node, ast.Import):
            for alias in node.names:
                asname = alias.asname or alias.name.split('.')[0]
                if alias.name == 'rust_preview' or alias.name.endswith('.rust_preview'):
                    env[asname] = _RUST_PREVIEW
                elif alias.name == 'functools':
                    env[asname] = {'partial': _PARTIAL_CTOR}
                elif (sibling := self.tests_dir / f'{alias.name}.py').is_file():
                    self.load_module(sibling)
                    env[asname] = _ModuleRef(sibling.resolve())
        elif isinstance(node, ast.ImportFrom) and node.module:
            if node.module == 'functools':
                for alias in node.names:
                    if alias.name == 'partial':
                        env[alias.asname or alias.name] = _PARTIAL_CTOR
            elif node.module == 'rust_preview' or node.module.endswith('.rust_preview'):
                for alias in node.names:
                    if alias.name in _RP_ATTRS:
                        env[alias.asname or alias.name] = _RP_ATTRS[alias.name]
            elif (sibling := self.tests_dir / f'{node.module}.py').is_file():
                sub = self.load_module(sibling)['env']
                for alias in node.names:
                    if alias.name == '*':
                        env.update({k: v for k, v in sub.items() if not k.startswith('_')})
                    elif alias.name in sub:
                        env[alias.asname or alias.name] = sub[alias.name]

    def load_module(self, path):
        path = path.resolve()
        if path in self.modules:
            return self.modules[path]
        if path in self.loading:
            return {'tree': ast.Module(body=[], type_ignores=[]), 'env': {}}
        self.loading.add(path)
        tree = ast.parse(path.read_text(), filename=str(path))
        env = {}
        mod = self.modules[path] = {'tree': tree, 'env': env}
        for node in tree.body:
            if isinstance(node, (ast.Import, ast.ImportFrom)):
                self._apply_import(node, env)
            elif isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef)):
                env[node.name] = _Func(path, node, None)
        for _ in range(2):
            for node in tree.body:
                if isinstance(node, ast.Assign) and (val := self.eval_expr(node.value, env, path)) is not _UNKNOWN:
                    for t in node.targets:
                        _bind_target(t, val, env)
        self.loading.discard(path)
        return mod

    def _val_reaches_sink(self, val, call, seen, cur_node):
        while isinstance(val, _Partial):
            val = val.target
        if val in (_SINK_CONTROL, _SINK_BATCH, _BATCH_CTOR):
            return True, False
        if val is _SINK_BUILD:
            return _is_build_with_edits(call), False
        if isinstance(val, _Func) and val.node is not cur_node:
            vkey = (val.path, val.node.lineno, val.node.col_offset)
            return (False, True) if vkey in seen else (self._reaches_sink(val, seen), False)
        return False, False

    def _reaches_sink(self, fobj, seen=None):
        key = (fobj.path, fobj.node.lineno, fobj.node.col_offset)
        if key in self.sink_cache:
            return self.sink_cache[key]
        seen = set() if seen is None else seen
        if key in seen:
            return False
        seen.add(key)
        local_env = dict(self.modules[fobj.path]['env'])
        nodes = list(ast.walk(fobj.node))
        for n in nodes:
            if isinstance(n, (ast.Import, ast.ImportFrom)):
                self._apply_import(n, local_env)
        call_funcs = {id(n.func): n for n in nodes if isinstance(n, ast.Call)}
        result, hit_cycle = False, False
        for n in nodes:
            ref = None
            if isinstance(n, ast.Attribute) and isinstance(n.value, ast.Name):
                base = local_env.get(n.value.id)
                ref = (_RP_ATTRS.get(n.attr) if base is _RUST_PREVIEW
                       else self.modules[base.path]['env'].get(n.attr) if isinstance(base, _ModuleRef) else None)
            elif isinstance(n, ast.Name):
                ref = local_env.get(n.id)
            if ref is not None:
                hit, cyc = self._val_reaches_sink(ref, call_funcs.get(id(n)), seen, fobj.node)
                hit_cycle |= cyc
                if hit:
                    result = True
                    break
        seen.discard(key)
        if result or not hit_cycle:
            self.sink_cache[key] = result
        return result

    def _is_control_carrier(self, val):
        if isinstance(val, (_Sink, _Partial)):
            return True
        if isinstance(val, _Func):
            return self._reaches_sink(val)
        if isinstance(val, _Choices):
            return any(self._is_control_carrier(o) for o in val.options)
        seq = val.values() if isinstance(val, dict) else val if isinstance(val, (tuple, list)) else ()
        return any(self._is_control_carrier(x) for x in seq)

    def _bind_func_args(self, fobj, pos_args, kw_args):
        fnode, mod_env = fobj.node, self.modules[fobj.path]['env']
        fenv = dict(fobj.closure if fobj.closure is not None else mod_env)
        arg_names = [a.arg for a in fnode.args.args]
        fenv.update({name: _UNKNOWN for name in arg_names})
        for name, dnode in zip(arg_names[len(arg_names) - len(fnode.args.defaults):], fnode.args.defaults):
            fenv[name] = self.eval_expr(dnode, mod_env, fobj.path)
        for kwarg, dnode in zip(fnode.args.kwonlyargs, fnode.args.kw_defaults):
            fenv[kwarg.arg] = self.eval_expr(dnode, mod_env, fobj.path) if dnode is not None else _UNKNOWN
        fenv.update(zip(arg_names, pos_args))
        if fnode.args.vararg:
            fenv[fnode.args.vararg.arg] = tuple(pos_args[len(arg_names):])
        valid_kw = set(arg_names) | {a.arg for a in fnode.args.kwonlyargs}
        fenv.update({k: v for k, v in kw_args.items() if k in valid_kw})
        if fnode.args.kwarg:
            fenv[fnode.args.kwarg.arg] = {k: v for k, v in kw_args.items() if k not in valid_kw}
        return fenv

    def eval_expr(self, node, env, cur_path):
        ev = lambda n: self.eval_expr(n, env, cur_path)
        if isinstance(node, ast.Constant):
            return node.value
        if isinstance(node, ast.Name):
            return env.get(node.id, _UNKNOWN)
        if isinstance(node, ast.Attribute):
            base = ev(node.value)
            if base is _RUST_PREVIEW:
                return _RP_ATTRS.get(node.attr, _UNKNOWN)
            if isinstance(base, _ModuleRef):
                return self.modules[base.path]['env'].get(node.attr, _UNKNOWN)
            return base.get(node.attr, _UNKNOWN) if isinstance(base, dict) and base.get('partial') is _PARTIAL_CTOR else _UNKNOWN
        if isinstance(node, ast.Subscript):
            return self._eval_subscript(node, env, cur_path)
        if isinstance(node, ast.UnaryOp):
            if (val := ev(node.operand)) is _UNKNOWN:
                return _UNKNOWN
            if isinstance(node.op, ast.Not):
                return not val
            return (-val if isinstance(node.op, ast.USub) else +val) if isinstance(node.op, (ast.USub, ast.UAdd)) and isinstance(val, (int, float)) else _UNKNOWN
        if isinstance(node, ast.BoolOp):
            vals = [ev(v) for v in node.values]
            if any(v is _UNKNOWN or isinstance(v, _Choices) for v in vals):
                return _UNKNOWN
            cur = vals[0]
            for nxt in vals[1:]:
                cur = (cur and nxt) if isinstance(node.op, ast.And) else (cur or nxt)
            return cur
        if isinstance(node, ast.BinOp):
            left, right = ev(node.left), ev(node.right)
            if _UNKNOWN in (left, right):
                return _UNKNOWN
            if isinstance(node.op, ast.Add) and type(left) is type(right) and isinstance(left, (str, bytes, tuple, list, int, float)):
                return left + right
            return left * right if isinstance(node.op, ast.Mult) and isinstance(left, (str, bytes, tuple, list)) and isinstance(right, int) else _UNKNOWN
        if isinstance(node, (ast.Tuple, ast.List)):
            items = []
            for elem in node.elts:
                if isinstance(elem, ast.Starred):
                    val = ev(elem.value)
                    items.extend(val) if isinstance(val, (list, tuple)) else items.append(_UNKNOWN)
                else:
                    items.append(ev(elem))
            return tuple(items) if isinstance(node, ast.Tuple) else items
        if isinstance(node, ast.Dict):
            out = {}
            for k, v in zip(node.keys, node.values):
                if k is None and isinstance(dv := ev(v), dict):
                    out.update(dv)
                elif k is not None and (rk := ev(k)) is not _UNKNOWN:
                    out[rk] = ev(v)
            return out
        if isinstance(node, ast.JoinedStr):
            parts = []
            for v in node.values:
                if isinstance(v, ast.Constant) and isinstance(v.value, str):
                    parts.append(v.value)
                elif isinstance(v, ast.FormattedValue) and v.format_spec is None and v.conversion == -1 and (val := ev(v.value)) is not _UNKNOWN:
                    parts.append(str(val))
                else:
                    return _UNKNOWN
            return ''.join(parts)
        if isinstance(node, ast.IfExp):
            cond = self.eval_condition(node.test, env, cur_path)
            return ev(node.body if cond else node.orelse) if cond is not None else _make_choices(ev(node.body), ev(node.orelse))
        if isinstance(node, ast.Lambda):
            return _Func(cur_path, node, dict(env))
        if isinstance(node, (ast.ListComp, ast.GeneratorExp)):
            return self._eval_comp(node, env, cur_path)
        return self._eval_call_value(node, env, cur_path) if isinstance(node, ast.Call) else _UNKNOWN

    def _eval_subscript(self, node, env, cur_path):
        if (base := self.eval_expr(node.value, env, cur_path)) is _UNKNOWN:
            return _UNKNOWN
        if isinstance(node.slice, ast.Slice):
            bounds = tuple(self.eval_expr(x, env, cur_path) if x else None
                           for x in (node.slice.lower, node.slice.upper, node.slice.step))
            idx = _UNKNOWN if _UNKNOWN in bounds else slice(*bounds)
        else:
            idx = self.eval_expr(node.slice, env, cur_path)
            if idx is _UNKNOWN:
                return _Choices(tuple(base.values())) if isinstance(base, dict) and base else _UNKNOWN
        if idx is _UNKNOWN:
            return _UNKNOWN
        try:
            return base[idx]
        except (KeyError, IndexError, TypeError):
            return _UNKNOWN

    def _eval_comp(self, node, env, cur_path):
        def walk_gens(idx, cur_env):
            if idx == len(node.generators):
                return [self.eval_expr(node.elt, cur_env, cur_path)]
            gen = node.generators[idx]
            if not isinstance(it := self.eval_expr(gen.iter, cur_env, cur_path), (list, tuple)):
                return None
            out = []
            for val in it:
                nxt = dict(cur_env)
                _bind_target(gen.target, val, nxt)
                for flt in gen.ifs:
                    if (c := self.eval_condition(flt, nxt, cur_path)) is None:
                        return None
                    if not c:
                        break
                else:
                    if (sub := walk_gens(idx + 1, nxt)) is None:
                        return None
                    out.extend(sub)
            return out
        return _UNKNOWN if (res := walk_gens(0, env)) is None else res

    def _eval_call_value(self, node, env, cur_path):
        ev = lambda n: self.eval_expr(n, env, cur_path)
        target = ev(node.func)
        if target is _PARTIAL_CTOR and node.args:
            return _Partial(ev(node.args[0]), tuple(ev(a) for a in node.args[1:]),
                            {kw.arg: ev(kw.value) for kw in node.keywords if kw.arg})
        if isinstance(node.func, ast.Attribute):
            attr, base = node.func.attr, ev(node.func.value)
            if attr == 'encode' and not node.args and isinstance(base, str):
                return base.encode()
            if attr == 'fromhex' and isinstance(node.func.value, ast.Name) and node.func.value.id == 'bytes' and len(node.args) == 1:
                try:
                    return bytes.fromhex(val) if isinstance(val := ev(node.args[0]), str) else _UNKNOWN
                except ValueError:
                    return _UNKNOWN
            if attr == 'get' and len(node.args) in (1, 2) and isinstance(base, dict) and (key := ev(node.args[0])) is not _UNKNOWN:
                return base.get(key, ev(node.args[1]) if len(node.args) == 2 else None)
            if attr in ('values', 'items', 'keys') and not node.args and isinstance(base, dict):
                return list(getattr(base, attr)())
            if attr == 'replace' and len(node.args) == 2 and isinstance(base, (str, bytes)):
                a, b = ev(node.args[0]), ev(node.args[1])
                if type(base) is type(a) is type(b):
                    return base.replace(a, b)
        if isinstance(node.func, ast.Name) and node.func.id in ('tuple', 'list') and len(node.args) == 1:
            if isinstance(val := ev(node.args[0]), (list, tuple)):
                return tuple(val) if node.func.id == 'tuple' else list(val)
        if isinstance(target, _Func) and _is_pure_value_builder(target.node):
            key = ('val', target.path, target.node.lineno)
            if key not in self.call_stack:
                pos_args, kw_args, _ = self._expand_call_args(node, env, cur_path)
                fenv = self._bind_func_args(target, pos_args, kw_args)
                self.call_stack.add(key)
                try:
                    for stmt in target.node.body:
                        if isinstance(stmt, ast.Assign):
                            val = self.eval_expr(stmt.value, fenv, target.path)
                            for t in stmt.targets:
                                _bind_target(t, val, fenv)
                        elif isinstance(stmt, ast.Return) and stmt.value is not None:
                            return self.eval_expr(stmt.value, fenv, target.path)
                finally:
                    self.call_stack.discard(key)
        return _UNKNOWN

    def eval_condition(self, test, env, cur_path):
        if isinstance(test, ast.Constant) and isinstance(test.value, bool):
            return test.value
        if isinstance(test, ast.UnaryOp) and isinstance(test.op, ast.Not):
            return None if (sub := self.eval_condition(test.operand, env, cur_path)) is None else not sub
        if isinstance(test, ast.BoolOp):
            subs = [self.eval_condition(v, env, cur_path) for v in test.values]
            if isinstance(test.op, ast.And):
                return False if False in subs else (True if all(s is True for s in subs) else None)
            return True if True in subs else (False if all(s is False for s in subs) else None)
        if isinstance(test, ast.Compare) and len(test.ops) == 1 and len(test.comparators) == 1:
            if (fn := _CMP_OPS.get(type(test.ops[0]))) is not None:
                left, right = self.eval_expr(test.left, env, cur_path), self.eval_expr(test.comparators[0], env, cur_path)
                if _UNKNOWN not in (left, right) and not isinstance(left, _Choices) and not isinstance(right, _Choices):
                    try:
                        return fn(left, right)
                    except TypeError:
                        return None
        val = self.eval_expr(test, env, cur_path)
        return bool(val) if isinstance(val, (bool, type(None), int, str, bytes, tuple, list, dict)) else None

    def _expand_call_args(self, node, env, cur_path):
        pos_args, kw_args, unknown_kw = [], {}, False
        for a in node.args:
            if isinstance(a, ast.Starred):
                val = self.eval_expr(a.value, env, cur_path)
                pos_args.extend(val) if isinstance(val, (list, tuple)) else pos_args.append(_UNKNOWN)
            else:
                pos_args.append(self.eval_expr(a, env, cur_path))
        for kw in node.keywords:
            val = self.eval_expr(kw.value, env, cur_path)
            if kw.arg is not None:
                kw_args[kw.arg] = val
            elif isinstance(val, dict):
                kw_args.update(val)
            else:
                unknown_kw = True
        return pos_args, kw_args, unknown_kw

    def _record_unresolved(self, path, lineno, kind, reason):
        if (path.name, lineno) not in self.allowlist:
            self.unresolved.append(f'{path.name}:{lineno} [{kind}] unresolved control call: {reason}')

    def _record_sink_arg(self, path, lineno, kind, val):
        if val in (None, [], ()):
            return
        if val is _UNKNOWN:
            return self._record_unresolved(path, lineno, kind, 'edit expression could not be statically resolved')
        if isinstance(val, _Choices):
            for opt in val.options:
                self._record_sink_arg(path, lineno, kind, opt)
            return
        if not isinstance(val, (list, tuple)):
            return self._record_unresolved(path, lineno, kind, f'expected sequence of edit tuples, got {type(val).__name__}')
        batch = [item for item in val if (isinstance(item, tuple) and len(item) == 3
                 and isinstance(item[0], str) and item[0].endswith(_CONTROL_EXTS)
                 and isinstance(item[1], (str, bytes)) and (isinstance(item[2], (str, bytes)) or item[2] is _UNKNOWN))]
        if len(batch) != len(val):
            return self._record_unresolved(path, lineno, kind, 'edit tuple has unresolved file or anchor')
        if batch:
            self.batches.append((path, lineno, kind, batch))

    def _report_location(self, cur_path, sink_node, frame_stack, cur_params):
        if frame_stack:
            entry_path = frame_stack[0][0]
            if cur_path != entry_path:
                for fp, fl in reversed(frame_stack):
                    if fp == entry_path:
                        return fp, fl
            if len(frame_stack) > 1 and _call_uses_param(sink_node, cur_params):
                return frame_stack[-1]
        return cur_path, sink_node.lineno

    def inspect_call(self, node, env, cur_path, frame_stack, cur_params):
        for child in (*node.args, *(kw.value for kw in node.keywords)):
            self.scan_expr(child, env, cur_path, frame_stack, cur_params)
        if isinstance(node.func, ast.Call):
            self.inspect_call(node.func, env, cur_path, frame_stack, cur_params)
        target = self.eval_expr(node.func, env, cur_path)
        pos_args, kw_args, unknown_kw = self._expand_call_args(node, env, cur_path)
        while isinstance(target, _Partial):
            pos_args, kw_args, target = [*target.args, *pos_args], {**target.kwargs, **kw_args}, target.target
        if isinstance(target, _Sink):
            if target.kind == 'build' and not pos_args and 'edits' not in kw_args and not unknown_kw:
                return
            rpath, rline = self._report_location(cur_path, node, frame_stack, cur_params)
            if unknown_kw:
                return self._record_unresolved(rpath, rline, 'firmware', 'dynamic **kwargs in control call')
            self._record_sink_arg(rpath, rline, 'firmware', pos_args[0] if pos_args else kw_args.get('edits', None if target.kind == 'build' else _UNKNOWN))
            if target.kind != 'build':
                self._record_sink_arg(rpath, rline, 'dependency', kw_args.get('dependencies', ()))
            return
        if isinstance(target, _Func) and (
                self._reaches_sink(target) or any(self._is_control_carrier(v) for v in (*pos_args, *kw_args.values()))):
            key = ('exec', target.path, target.node.lineno, target.node.col_offset)
            if key in self.call_stack:
                return
            self.visited_funcs.add((target.path, target.node.lineno, target.node.col_offset))
            fenv = self._bind_func_args(target, pos_args, kw_args)
            body = [ast.Return(value=target.node.body)] if isinstance(target.node, ast.Lambda) else target.node.body
            self.call_stack.add(key)
            try:
                self.walk_body(body, fenv, target.path, [*frame_stack, (cur_path, node.lineno)], _param_names(target.node))
            finally:
                self.call_stack.discard(key)

    def scan_expr(self, expr, env, cur_path, frame_stack, cur_params):
        if isinstance(expr, ast.Call):
            self.inspect_call(expr, env, cur_path, frame_stack, cur_params)
            return
        for child in ast.iter_child_nodes(expr):
            if not isinstance(child, ast.Lambda):
                self.scan_expr(child, env, cur_path, frame_stack, cur_params)

    def _walk_if(self, stmt, env, cur_path, frame_stack, cur_params):
        self.scan_expr(stmt.test, env, cur_path, frame_stack, cur_params)
        if _is_main_guard(stmt):
            self.walk_body(stmt.body, env, cur_path, frame_stack, cur_params, mut_env=True)
            return
        if (cond := self.eval_condition(stmt.test, env, cur_path)) is not None:
            self.walk_body(stmt.body if cond else stmt.orelse, env, cur_path, frame_stack, cur_params, mut_env=True)
            return
        body_env, else_env = dict(env), dict(env)
        self.walk_body(stmt.body, body_env, cur_path, frame_stack, cur_params, mut_env=True)
        self.walk_body(stmt.orelse, else_env, cur_path, frame_stack, cur_params, mut_env=True)
        body_exits, else_exits = _always_exits(stmt.body), _always_exits(stmt.orelse)
        if body_exits != else_exits:
            env.update(else_env if body_exits else body_env)
        elif not body_exits:
            for k in set(body_env) | set(else_env):
                bv, ev = body_env.get(k, _MISSING), else_env.get(k, _MISSING)
                if bv is not ev and (bv is _MISSING or ev is _MISSING or bv != ev):
                    env[k] = _make_choices(_UNKNOWN if bv is _MISSING else bv, _UNKNOWN if ev is _MISSING else ev)

    def walk_body(self, stmts, parent_env, cur_path, frame_stack, cur_params, *, mut_env=False):
        env = parent_env if mut_env else dict(parent_env)
        for stmt in stmts:
            if isinstance(stmt, (ast.Import, ast.ImportFrom)):
                self._apply_import(stmt, env)
            elif isinstance(stmt, ast.Assign):
                self.scan_expr(stmt.value, env, cur_path, frame_stack, cur_params)
                val = self.eval_expr(stmt.value, env, cur_path)
                for t in stmt.targets:
                    _bind_target(t, val, env)
            elif isinstance(stmt, ast.AugAssign):
                self.scan_expr(stmt.value, env, cur_path, frame_stack, cur_params)
                if isinstance(stmt.target, ast.Name) and isinstance(stmt.op, ast.Add):
                    cur, rhs = env.get(stmt.target.id, _UNKNOWN), self.eval_expr(stmt.value, env, cur_path)
                    env[stmt.target.id] = cur + rhs if _UNKNOWN not in (cur, rhs) and type(cur) is type(rhs) else _UNKNOWN
            elif isinstance(stmt, (ast.FunctionDef, ast.AsyncFunctionDef)):
                env[stmt.name] = _Func(cur_path, stmt, dict(env))
            elif isinstance(stmt, ast.ClassDef):
                for item in stmt.body:
                    if isinstance(item, (ast.FunctionDef, ast.AsyncFunctionDef)) and item.name.startswith('test_'):
                        fobj = _Func(cur_path, item, dict(env))
                        self.visited_funcs.add((cur_path, item.lineno, item.col_offset))
                        self.walk_body(item.body, self._bind_func_args(fobj, [_UNKNOWN], {}), cur_path,
                                       [*frame_stack, (cur_path, item.lineno)], _param_names(item))
            elif isinstance(stmt, ast.For):
                self.scan_expr(stmt.iter, env, cur_path, frame_stack, cur_params)
                iter_val = self.eval_expr(stmt.iter, env, cur_path)
                for opt in (iter_val.options if isinstance(iter_val, _Choices) else (iter_val,)):
                    items = list(opt.keys()) if isinstance(opt, dict) else (opt if isinstance(opt, (list, tuple)) else (_UNKNOWN,))
                    for item in items:
                        loop_env = dict(env)
                        _bind_target(stmt.target, item, loop_env)
                        self.walk_body(stmt.body, loop_env, cur_path, frame_stack, cur_params)
                self.walk_body(stmt.orelse, env, cur_path, frame_stack, cur_params)
            elif isinstance(stmt, (ast.With, ast.AsyncWith)):
                wenv, mocked = dict(env), False
                for item in stmt.items:
                    self.scan_expr(item.context_expr, wenv, cur_path, frame_stack, cur_params)
                    ce = item.context_expr
                    if isinstance(ce, ast.Call):
                        if self.eval_expr(ce.func, wenv, cur_path) is _BATCH_CTOR and isinstance(item.optional_vars, ast.Name):
                            wenv[item.optional_vars.id] = _SINK_BATCH
                        elif (isinstance(ce.func, ast.Attribute) and ce.func.attr == 'object' and len(ce.args) >= 2
                              and self.eval_expr(ce.args[0], wenv, cur_path) is _RUST_PREVIEW
                              and self.eval_expr(ce.args[1], wenv, cur_path) in ('control', 'build')):
                            mocked = True
                if not mocked:
                    self.walk_body(stmt.body, wenv, cur_path, frame_stack, cur_params)
            elif isinstance(stmt, ast.If):
                self._walk_if(stmt, env, cur_path, frame_stack, cur_params)
            elif isinstance(stmt, ast.Try):
                for block in (stmt.body, *(h.body for h in stmt.handlers), stmt.orelse, stmt.finalbody):
                    self.walk_body(block, env, cur_path, frame_stack, cur_params)
            elif (isinstance(stmt, ast.Expr) and isinstance(stmt.value, ast.Call)
                  and isinstance(stmt.value.func, ast.Attribute) and isinstance(stmt.value.func.value, ast.Name)
                  and stmt.value.func.attr in ('append', 'extend') and len(stmt.value.args) == 1):
                self.scan_expr(stmt.value, env, cur_path, frame_stack, cur_params)
                if isinstance(lst := env.get(stmt.value.func.value.id, _UNKNOWN), list):
                    arg = self.eval_expr(stmt.value.args[0], env, cur_path)
                    added = [arg] if stmt.value.func.attr == 'append' else (list(arg) if isinstance(arg, (list, tuple)) else [_UNKNOWN])
                    env[stmt.value.func.value.id] = [*lst, *added]
            else:
                self.scan_expr(stmt, env, cur_path, frame_stack, cur_params)

    def run(self):
        test_files = [p.resolve() for p in sorted(self.tests_dir.glob('*.py')) if p.name not in SKIPPED_TEST_FILES]
        for path in test_files:
            self.load_module(path)
        for path in test_files:
            mod = self.modules[path]
            self.walk_body(mod['tree'].body, mod['env'], path, [(path, 1)], set())
        # Fallback: walk any unvisited function or method reaching a control sink so
        # uncalled fixtures are checked and dynamically-dispatched wrappers fail closed.
        for path in test_files:
            mod = self.modules[path]
            for top in mod['tree'].body:
                for node in (top.body if isinstance(top, ast.ClassDef) else (top,)):
                    if not isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef)):
                        continue
                    key = (path, node.lineno, node.col_offset)
                    fobj = mod['env'].get(node.name) if top is node else _Func(path, node, None)
                    if key not in self.visited_funcs and isinstance(fobj, _Func) and self._reaches_sink(fobj):
                        self.visited_funcs.add(key)
                        self.walk_body(node.body, self._bind_func_args(fobj, [], {}),
                                       path, [(path, node.lineno)], _param_names(node))


def _verify_batch(path, lineno, kind, batch, repo_root, cache, failures):
    state, checked = {}, 0
    for rel_name, old, new in batch:
        if rel_name not in state:
            base = _load_target_source(kind, rel_name, repo_root, cache)
            if base is None:
                failures.append(f'{path.name}:{lineno} [{kind}] {rel_name}: missing target file')
            state[rel_name] = _UNKNOWN if base is None else base
        current = state[rel_name]
        if current is _UNKNOWN:
            continue
        if current is _DYNAMIC_REPL:
            failures.append(f'{path.name}:{lineno} [{kind}] {rel_name}: cannot verify edit after dynamic replacement')
            state[rel_name] = _UNKNOWN
            continue
        if kind == 'dependency':
            needle = old.encode() if isinstance(old, str) else old
            repl = new if new is _UNKNOWN else (new.encode() if isinstance(new, str) else new)
        elif not isinstance(old, str):
            failures.append(f'{path.name}:{lineno} [firmware] {rel_name}: firmware anchor must be str')
            state[rel_name] = _UNKNOWN
            continue
        else:
            needle, repl = old, new if isinstance(new, str) else _UNKNOWN
        checked += 1
        if (count := current.count(needle)) != 1:
            preview = repr(old)
            preview = preview[:87] + '...' if len(preview) > 90 else preview
            failures.append(f'{path.name}:{lineno} [{kind}] {rel_name}: expected 1 match, found {count} for {preview}')
            state[rel_name] = _UNKNOWN
        else:
            state[rel_name] = _DYNAMIC_REPL if repl is _UNKNOWN else current.replace(needle, repl)
    return checked


def check_preview_control_anchors(repo_root=ROOT, *, allowlist=DYNAMIC_ALLOWLIST):
    """Verify every preview control call resolves and each anchor occurs once."""
    analyzer = _Analyzer(repo_root, allowlist=allowlist)
    analyzer.run()
    cache, failures, checked, seen = {}, list(dict.fromkeys(analyzer.unresolved)), 0, set()
    for path, lineno, kind, batch in analyzer.batches:
        sig = (path, kind, tuple((n, o, None if r is _UNKNOWN else r) for n, o, r in batch))
        if sig not in seen:
            seen.add(sig)
            checked += _verify_batch(path, lineno, kind, batch, repo_root, cache, failures)
    return checked, failures
