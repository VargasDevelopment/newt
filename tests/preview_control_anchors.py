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

from preview_control_anchor_source import (
    ROOT, _BATCH_CTOR, _CMP_OPS, _CONTROL_EXTS, _LIST_DICT_MUTATORS, _MAYBE_SINK, _MISSING,
    _PARTIAL_CTOR, _RP_ATTRS, _RUST_PREVIEW, _SINK_BATCH, _SINK_BUILD, _SINK_CONTROL, _UNKNOWN,
    _Choices, _Func, _ModuleRef, _Partial, _Sink, _always_exits, _bind_target, _call_uses_param,
    _invalidate_name, _in_place_mutated_names, _is_build_with_edits, _is_main_guard,
    _is_pure_value_builder, _make_choices, _mutated_names, _param_names, _pattern_names,
    _root_name, _scope_decls, _target_names, _verify_batch,
)

# Files skipped from scanning: this checker and the harness unit tests
# (which build synthetic controls against temporary scratch directories).
SKIPPED_TEST_FILES = frozenset({
    'preview_control_anchors.py', 'preview_control_anchor_source.py', 'rust_preview_control_test.py',
    'code_health_hub_test.py',
})
# Explicit (filename, lineno) allowlist for genuinely dynamic non-static
# control calls. Empty today because every preview test resolves statically.
DYNAMIC_ALLOWLIST = frozenset()


class _Analyzer:
    """Interprocedural static extractor for preview negative-control calls."""

    def __init__(self, repo_root, allowlist=DYNAMIC_ALLOWLIST):
        self.tests_dir = (repo_root / 'tests').resolve()
        self.allowlist = allowlist
        self.modules, self.loading, self.sink_cache = {}, set(), {}
        self.visited_funcs, self.call_stack = set(), set()
        self.defined_funcs, self.mocked_nodes = {}, set()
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
        global_mutated = set()
        for node in ast.walk(tree):
            if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef)):
                gnames, _ = _scope_decls(node.body)
                if gnames:
                    global_mutated.update(gnames & _mutated_names(node.body))
                global_mutated.update(_in_place_mutated_names(node.body) - _param_names(node))
        mod = self.modules[path] = {'tree': tree, 'env': env, 'global_mutated': global_mutated}
        for node in tree.body:
            if isinstance(node, (ast.Import, ast.ImportFrom)):
                self._apply_import(node, env)
            elif isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef)):
                env[node.name] = _Func(path, node, None)
        for _ in range(2):
            for node in tree.body:
                if isinstance(node, ast.Assign) and (val := self.eval_expr(node.value, env, path)) is not _UNKNOWN:
                    for t in node.targets:
                        _bind_target(t, val, env, sink_check=self._has_sink_ref)
        for name in global_mutated:
            if name in env:
                _invalidate_name(env, name, sink_check=self._has_sink_ref)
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

    def _record_defined_func(self, fobj):
        key = (fobj.path, fobj.node.lineno, fobj.node.col_offset)
        bucket = self.defined_funcs.setdefault(key, [])
        if len(bucket) < 16 and not any(f.closure is fobj.closure for f in bucket):
            bucket.append(fobj)

    def _reaches_sink(self, fobj, seen=None):
        key = (fobj.path, fobj.node.lineno, fobj.node.col_offset)
        if fobj.reaches is not None:
            return fobj.reaches
        if fobj.closure is None and key in self.sink_cache:
            fobj.reaches = self.sink_cache[key]
            return fobj.reaches
        seen = set() if seen is None else seen
        if key in seen:
            return False
        seen.add(key)
        local_env = dict(self.modules[fobj.path]['env']) if fobj.closure is None else dict(fobj.closure)
        nodes = list(ast.walk(fobj.node))
        for n in nodes:
            if isinstance(n, (ast.Import, ast.ImportFrom)):
                self._apply_import(n, local_env)
        call_funcs = {id(n.func): n for n in nodes if isinstance(n, ast.Call)}
        attr_bases = {id(n.value) for n in nodes if isinstance(n, ast.Attribute)}
        result, hit_cycle = False, False
        for n in nodes:
            ref = None
            if isinstance(n, ast.Attribute) and isinstance(n.value, ast.Name):
                base = local_env.get(n.value.id)
                ref = (_RP_ATTRS.get(n.attr) if base is _RUST_PREVIEW
                       else self.modules[base.path]['env'].get(n.attr) if isinstance(base, _ModuleRef) else None)
            elif isinstance(n, ast.Name):
                ref = local_env.get(n.id)
                if (ref is _RUST_PREVIEW or isinstance(ref, _ModuleRef)) and id(n) not in attr_bases:
                    result = True
                    break
            if ref is not None:
                hit, cyc = self._val_reaches_sink(ref, call_funcs.get(id(n)), seen, fobj.node)
                hit_cycle |= cyc
                if hit:
                    result = True
                    break
        seen.discard(key)
        if result or not hit_cycle:
            fobj.reaches = result
            if fobj.closure is None:
                self.sink_cache[key] = result
        return result

    def _has_sink_ref(self, val, seen=None):
        if val in (_MAYBE_SINK, _RUST_PREVIEW, _BATCH_CTOR) or isinstance(val, (_Sink, _Partial, _ModuleRef)):
            return True
        if isinstance(val, _Func):
            return self._reaches_sink(val)
        if not isinstance(val, (_Choices, dict, list, tuple)):
            return False
        seen = set() if seen is None else seen
        if id(val) in seen:
            return False
        seen.add(id(val))
        seq = val.options if isinstance(val, _Choices) else val.values() if isinstance(val, dict) else val
        return any(self._has_sink_ref(x, seen) for x in seq)

    def _is_control_carrier(self, val):
        if val is _MAYBE_SINK or isinstance(val, (_Sink, _Partial)):
            return True
        if isinstance(val, _Func):
            return self._reaches_sink(val)
        if isinstance(val, _Choices):
            return any(self._is_control_carrier(o) for o in val.options)
        seq = val.values() if isinstance(val, dict) else val if isinstance(val, (tuple, list)) else ()
        return any(self._is_control_carrier(x) for x in seq)

    def _bind_func_args(self, fobj, pos_args, kw_args):
        fnode, mod_env = fobj.node, self.modules[fobj.path]['env']
        default_env = fobj.closure if fobj.closure is not None else mod_env
        fenv = dict(default_env)
        arg_names = [a.arg for a in fnode.args.args]
        fenv.update({name: _UNKNOWN for name in arg_names})
        for name, dnode in zip(arg_names[len(arg_names) - len(fnode.args.defaults):], fnode.args.defaults):
            fenv[name] = self.eval_expr(dnode, default_env, fobj.path)
        for kwarg, dnode in zip(fnode.args.kwonlyargs, fnode.args.kw_defaults):
            fenv[kwarg.arg] = self.eval_expr(dnode, default_env, fobj.path) if dnode is not None else _UNKNOWN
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
            if base is _MAYBE_SINK:
                return _MAYBE_SINK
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
            fobj = _Func(cur_path, node, env)
            self._record_defined_func(fobj)
            return fobj
        if isinstance(node, ast.NamedExpr):
            return ev(node.value)
        if isinstance(node, (ast.ListComp, ast.GeneratorExp)):
            return self._eval_comp(node, env, cur_path)
        return self._eval_call_value(node, env, cur_path) if isinstance(node, ast.Call) else _UNKNOWN

    def _eval_subscript(self, node, env, cur_path):
        if (base := self.eval_expr(node.value, env, cur_path)) is _UNKNOWN:
            return _UNKNOWN
        if base is _MAYBE_SINK:
            return _MAYBE_SINK
        if isinstance(node.slice, ast.Slice):
            bounds = tuple(self.eval_expr(x, env, cur_path) if x else None
                           for x in (node.slice.lower, node.slice.upper, node.slice.step))
            idx = _UNKNOWN if _UNKNOWN in bounds else slice(*bounds)
        else:
            idx = self.eval_expr(node.slice, env, cur_path)
            if idx is _UNKNOWN:
                if isinstance(base, dict) and base:
                    return _Choices(tuple(base.values()))
                if isinstance(base, (list, tuple)) and base and any(self._has_sink_ref(x) for x in base):
                    return _Choices(tuple(base))
                return _UNKNOWN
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
        if isinstance(node.func, ast.Name) and node.func.id == 'getattr' and len(node.args) >= 2:
            base, attr = ev(node.args[0]), ev(node.args[1])
            if self._has_sink_ref(base):
                if isinstance(attr, str):
                    if base is _RUST_PREVIEW:
                        return _RP_ATTRS.get(attr, _UNKNOWN)
                    if isinstance(base, _ModuleRef):
                        return self.modules[base.path]['env'].get(attr, _UNKNOWN)
                return _MAYBE_SINK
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
        choice_idx = next((i for i, item in enumerate(val) if isinstance(item, _Choices)), None)
        if choice_idx is not None:
            for opt in val[choice_idx].options:
                self._record_sink_arg(path, lineno, kind, [*val[:choice_idx], opt, *val[choice_idx + 1:]])
            return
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

    def _dispatch_target(self, target, node, pos_args, kw_args, unknown_kw, env, cur_path, frame_stack, cur_params):
        while isinstance(target, _Partial):
            pos_args, kw_args, target = [*target.args, *pos_args], {**target.kwargs, **kw_args}, target.target
        if isinstance(target, _Choices):
            for opt in target.options:
                self._dispatch_target(opt, node, pos_args, kw_args, unknown_kw, env, cur_path, frame_stack, cur_params)
            return
        if target is _MAYBE_SINK:
            rpath, rline = self._report_location(cur_path, node, frame_stack, cur_params)
            self._record_unresolved(rpath, rline, 'firmware', 'control callee could not be statically resolved')
            return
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
        if isinstance(target, _Func):
            if not isinstance(target.node, ast.Lambda):
                _, nonlocals_ = _scope_decls(target.node.body)
                mut = (nonlocals_ & _mutated_names(target.node.body)) | (
                    _in_place_mutated_names(target.node.body) - _param_names(target.node))
                for name in mut:
                    if target.closure is not None and name in target.closure:
                        _invalidate_name(target.closure, name, sink_check=self._has_sink_ref)
                    if name in env and name not in cur_params:
                        _invalidate_name(env, name, sink_check=self._has_sink_ref)
            if self._reaches_sink(target) or any(self._is_control_carrier(v) for v in (*pos_args, *kw_args.values())):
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

    def inspect_call(self, node, env, cur_path, frame_stack, cur_params):
        for child in (*node.args, *(kw.value for kw in node.keywords)):
            self.scan_expr(child, env, cur_path, frame_stack, cur_params)
        if isinstance(node.func, ast.Call):
            self.inspect_call(node.func, env, cur_path, frame_stack, cur_params)
        elif isinstance(node.func, ast.Attribute):
            self.scan_expr(node.func.value, env, cur_path, frame_stack, cur_params)
        target = self.eval_expr(node.func, env, cur_path)
        pos_args, kw_args, unknown_kw = self._expand_call_args(node, env, cur_path)
        self._dispatch_target(target, node, pos_args, kw_args, unknown_kw, env, cur_path, frame_stack, cur_params)
        if isinstance(node.func, ast.Attribute) and node.func.attr in _LIST_DICT_MUTATORS:
            if (root := _root_name(node.func.value)) is not None and root in env:
                tainted = any(self._has_sink_ref(v) for v in (*pos_args, *kw_args.values()))
                _invalidate_name(env, root, tainted=tainted, sink_check=self._has_sink_ref)
        if (mod := self.modules.get(cur_path)) is not None and mod['global_mutated']:
            for gname in mod['global_mutated']:
                if gname in env and gname not in cur_params:
                    _invalidate_name(env, gname, sink_check=self._has_sink_ref)

    def scan_expr(self, expr, env, cur_path, frame_stack, cur_params):
        if isinstance(expr, ast.Call):
            self.inspect_call(expr, env, cur_path, frame_stack, cur_params)
            return
        if isinstance(expr, ast.Lambda):
            self._record_defined_func(_Func(cur_path, expr, env))
            return
        if isinstance(expr, ast.NamedExpr):
            self.scan_expr(expr.value, env, cur_path, frame_stack, cur_params)
            val = self.eval_expr(expr.value, env, cur_path)
            _invalidate_name(env, expr.target.id, tainted=self._has_sink_ref(val), sink_check=self._has_sink_ref)
            return
        for child in ast.iter_child_nodes(expr):
            self.scan_expr(child, env, cur_path, frame_stack, cur_params)

    def _invalidate_block_mutations(self, env, names, post_envs):
        for name in names:
            tainted = any(self._has_sink_ref(e.get(name, _MISSING)) for e in (env, *post_envs))
            _invalidate_name(env, name, tainted=tainted, sink_check=self._has_sink_ref)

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
                    _bind_target(t, val, env, sink_check=self._has_sink_ref)
            elif isinstance(stmt, ast.AnnAssign):
                if stmt.value is not None:
                    self.scan_expr(stmt.value, env, cur_path, frame_stack, cur_params)
                    _bind_target(stmt.target, self.eval_expr(stmt.value, env, cur_path), env, sink_check=self._has_sink_ref)
            elif isinstance(stmt, ast.AugAssign):
                self.scan_expr(stmt.value, env, cur_path, frame_stack, cur_params)
                rhs = self.eval_expr(stmt.value, env, cur_path)
                if isinstance(stmt.target, ast.Name) and isinstance(stmt.op, ast.Add):
                    cur = env.get(stmt.target.id, _UNKNOWN)
                    if _UNKNOWN not in (cur, rhs) and type(cur) is type(rhs):
                        nxt = cur + rhs
                        if isinstance(cur, list):
                            for key, val in list(env.items()):
                                if key != stmt.target.id and val is cur:
                                    env[key] = nxt
                        env[stmt.target.id] = nxt
                    else:
                        _invalidate_name(env, stmt.target.id, tainted=self._has_sink_ref(rhs), sink_check=self._has_sink_ref)
                else:
                    names = set()
                    _target_names(stmt.target, names)
                    for name in names:
                        _invalidate_name(env, name, tainted=self._has_sink_ref(rhs), sink_check=self._has_sink_ref)
            elif isinstance(stmt, ast.Delete):
                for t in stmt.targets:
                    self.scan_expr(t, env, cur_path, frame_stack, cur_params)
                    names = set()
                    _target_names(t, names)
                    for name in names:
                        _invalidate_name(env, name, sink_check=self._has_sink_ref)
            elif isinstance(stmt, (ast.FunctionDef, ast.AsyncFunctionDef)):
                fobj = _Func(cur_path, stmt, env)
                env[stmt.name] = fobj
                self._record_defined_func(fobj)
            elif isinstance(stmt, ast.ClassDef):
                for item in stmt.body:
                    if isinstance(item, (ast.FunctionDef, ast.AsyncFunctionDef)) and item.name.startswith('test_'):
                        fobj = _Func(cur_path, item, env)
                        self.visited_funcs.add((cur_path, item.lineno, item.col_offset))
                        self.walk_body(item.body, self._bind_func_args(fobj, [_UNKNOWN], {}), cur_path,
                                       [*frame_stack, (cur_path, item.lineno)], _param_names(item))
            elif isinstance(stmt, (ast.For, ast.AsyncFor)):
                self.scan_expr(stmt.iter, env, cur_path, frame_stack, cur_params)
                iter_val = self.eval_expr(stmt.iter, env, cur_path)
                post_envs = []
                for opt in (iter_val.options if isinstance(iter_val, _Choices) else (iter_val,)):
                    items = list(opt.keys()) if isinstance(opt, dict) else (opt if isinstance(opt, (list, tuple)) else (_UNKNOWN,))
                    for item in items:
                        loop_env = dict(env)
                        _bind_target(stmt.target, item, loop_env, sink_check=self._has_sink_ref)
                        self.walk_body(stmt.body, loop_env, cur_path, frame_stack, cur_params, mut_env=True)
                        post_envs.append(loop_env)
                else_env = dict(env)
                self.walk_body(stmt.orelse, else_env, cur_path, frame_stack, cur_params, mut_env=True)
                post_envs.append(else_env)
                names = _mutated_names((*stmt.body, *stmt.orelse))
                _target_names(stmt.target, names)
                self._invalidate_block_mutations(env, names, post_envs)
            elif isinstance(stmt, ast.While):
                self.scan_expr(stmt.test, env, cur_path, frame_stack, cur_params)
                body_env, else_env = dict(env), dict(env)
                self.walk_body(stmt.body, body_env, cur_path, frame_stack, cur_params, mut_env=True)
                self.walk_body(stmt.orelse, else_env, cur_path, frame_stack, cur_params, mut_env=True)
                self._invalidate_block_mutations(env, _mutated_names((*stmt.body, *stmt.orelse)), (body_env, else_env))
            elif isinstance(stmt, (ast.With, ast.AsyncWith)):
                mocked, bindings = False, []
                for item in stmt.items:
                    self.scan_expr(item.context_expr, env, cur_path, frame_stack, cur_params)
                    ce = item.context_expr
                    if isinstance(ce, ast.Call):
                        if self.eval_expr(ce.func, env, cur_path) is _BATCH_CTOR and item.optional_vars is not None:
                            bindings.append((item.optional_vars, _SINK_BATCH))
                            continue
                        if (isinstance(ce.func, ast.Attribute) and ce.func.attr == 'object' and len(ce.args) >= 2
                                and self.eval_expr(ce.args[0], env, cur_path) is _RUST_PREVIEW
                                and self.eval_expr(ce.args[1], env, cur_path) in ('control', 'build')):
                            mocked = True
                    if item.optional_vars is not None:
                        bindings.append((item.optional_vars, _UNKNOWN))
                if mocked:
                    self.mocked_nodes.update(id(n) for n in ast.walk(stmt))
                else:
                    for target, val in bindings:
                        _bind_target(target, val, env, sink_check=self._has_sink_ref)
                    self.walk_body(stmt.body, env, cur_path, frame_stack, cur_params, mut_env=True)
            elif isinstance(stmt, ast.If):
                self._walk_if(stmt, env, cur_path, frame_stack, cur_params)
            elif isinstance(stmt, ast.Try):
                blocks = (stmt.body, *(h.body for h in stmt.handlers), stmt.orelse, stmt.finalbody)
                post_envs = []
                for block in blocks:
                    benv = dict(env)
                    self.walk_body(block, benv, cur_path, frame_stack, cur_params, mut_env=True)
                    post_envs.append(benv)
                names = _mutated_names([s for block in blocks for s in block])
                for h in stmt.handlers:
                    if isinstance(h.name, str):
                        names.add(h.name)
                self._invalidate_block_mutations(env, names, post_envs)
            elif hasattr(ast, 'Match') and isinstance(stmt, ast.Match):
                self.scan_expr(stmt.subject, env, cur_path, frame_stack, cur_params)
                post_envs, names = [], set()
                for case in stmt.cases:
                    cenv = dict(env)
                    cnames = set()
                    _pattern_names(case.pattern, cnames)
                    for cname in cnames:
                        _invalidate_name(cenv, cname, sink_check=self._has_sink_ref)
                    if case.guard is not None:
                        self.scan_expr(case.guard, cenv, cur_path, frame_stack, cur_params)
                    self.walk_body(case.body, cenv, cur_path, frame_stack, cur_params, mut_env=True)
                    post_envs.append(cenv)
                    names.update(cnames)
                    names.update(_mutated_names(case.body))
                self._invalidate_block_mutations(env, names, post_envs)
            elif (isinstance(stmt, ast.Expr) and isinstance(stmt.value, ast.Call)
                  and isinstance(stmt.value.func, ast.Attribute) and isinstance(stmt.value.func.value, ast.Name)
                  and stmt.value.func.attr in ('append', 'extend') and len(stmt.value.args) == 1
                  and not stmt.value.keywords):
                self.scan_expr(stmt.value.args[0], env, cur_path, frame_stack, cur_params)
                name = stmt.value.func.value.id
                if isinstance(lst := env.get(name, _UNKNOWN), list):
                    arg = self.eval_expr(stmt.value.args[0], env, cur_path)
                    added = [arg] if stmt.value.func.attr == 'append' else (list(arg) if isinstance(arg, (list, tuple)) else [_UNKNOWN])
                    nxt = [*lst, *added]
                    for key, val in list(env.items()):
                        if key != name and val is lst:
                            env[key] = nxt
                    env[name] = nxt
                elif name in env:
                    _invalidate_name(env, name, tainted=self._has_sink_ref(self.eval_expr(stmt.value.args[0], env, cur_path)),
                                     sink_check=self._has_sink_ref)
            else:
                self.scan_expr(stmt, env, cur_path, frame_stack, cur_params)
                for name in _mutated_names((stmt,)):
                    if name in env:
                        _invalidate_name(env, name, sink_check=self._has_sink_ref)

    def run(self):
        test_files = [p.resolve() for p in sorted(self.tests_dir.glob('*.py')) if p.name not in SKIPPED_TEST_FILES]
        for path in test_files:
            self.load_module(path)
        for path in test_files:
            mod = self.modules[path]
            self.walk_body(mod['tree'].body, mod['env'], path, [(path, 1)], set())
        # Fallback: walk any unvisited function, method, nested def, or lambda
        # at any depth that reaches a control sink (fixed-point so closures bound
        # inside unvisited outer defs are also checked).
        all_funcs = []
        for path in test_files:
            mod = self.modules[path]
            top_nodes = set(mod['tree'].body)
            for node in ast.walk(mod['tree']):
                if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef, ast.Lambda)):
                    default_fobj = mod['env'].get(node.name) if node in top_nodes else _Func(path, node, None)
                    all_funcs.append((path, node, (path, node.lineno, node.col_offset), default_fobj))
        changed = True
        while changed:
            changed = False
            for path, node, key, default_fobj in all_funcs:
                if key in self.visited_funcs or id(node) in self.mocked_nodes:
                    continue
                candidates = self.defined_funcs.get(key) or ([default_fobj] if isinstance(default_fobj, _Func) else [])
                sink_candidates = [f for f in candidates if isinstance(f, _Func) and self._reaches_sink(f)]
                if not sink_candidates:
                    continue
                self.visited_funcs.add(key)
                changed = True
                body = [ast.Return(value=node.body)] if isinstance(node, ast.Lambda) else node.body
                for fobj in sink_candidates:
                    self.walk_body(body, self._bind_func_args(fobj, [], {}),
                                   path, [(path, node.lineno)], _param_names(node))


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
