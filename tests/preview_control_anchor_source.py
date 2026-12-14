"""Pure AST value helpers, target source loader, and batch verifier for preview control anchors."""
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
_LIST_DICT_MUTATORS = frozenset({
    'append', 'extend', 'insert', 'pop', 'remove', 'clear', 'reverse', 'sort', 'update', 'setdefault',
})


class _Choices:
    """Distinct choice wrapper (not a tuple subclass, so it cannot be mistaken for an edit tuple)."""
    __slots__ = ('options',)

    def __init__(self, options):
        self.options = options


class _Func:
    __slots__ = ('path', 'node', 'closure', 'reaches')

    def __init__(self, path, node, closure=None):
        self.path, self.node, self.closure, self.reaches = path, node, closure, None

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


def _target_names(target, names):
    if isinstance(target, ast.Name):
        names.add(target.id)
    elif isinstance(target, (ast.Tuple, ast.List)):
        for elem in target.elts:
            _target_names(elem.value if isinstance(elem, ast.Starred) else elem, names)
    elif isinstance(target, ast.Subscript) and isinstance(target.value, ast.Name):
        names.add(target.value.id)


def _mutated_names(stmts):
    """Names bound or mutated in `stmts` without descending into nested defs/classes/lambdas."""
    names, stack = set(), list(stmts)
    while stack:
        node = stack.pop()
        if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef, ast.ClassDef, ast.Lambda)):
            continue
        if isinstance(node, ast.Assign):
            for t in node.targets:
                _target_names(t, names)
        elif isinstance(node, (ast.AugAssign, ast.AnnAssign)):
            _target_names(node.target, names)
        elif isinstance(node, (ast.For, ast.AsyncFor)):
            _target_names(node.target, names)
        elif isinstance(node, (ast.With, ast.AsyncWith)):
            for item in node.items:
                if item.optional_vars is not None:
                    _target_names(item.optional_vars, names)
        elif isinstance(node, ast.Delete):
            for t in node.targets:
                _target_names(t, names)
        elif isinstance(node, ast.ExceptHandler) and isinstance(node.name, str):
            names.add(node.name)
        elif (isinstance(node, ast.Call) and isinstance(node.func, ast.Attribute)
              and isinstance(node.func.value, ast.Name) and node.func.attr in _LIST_DICT_MUTATORS):
            names.add(node.func.value.id)
        stack.extend(ast.iter_child_nodes(node))
    return names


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
