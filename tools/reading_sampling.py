"""Optional bounded warm sampling and timing capture; journey semantics are explicit callbacks.

No producer/evaluator imports, independent connections, discovery, or retries.
"""
import re

from dev_usb_panel_telemetry import decode_panel_ring

PANEL_CLASSES = {'fast': 'mono_fast_api_mode', 'full': 'mono_full_api_mode'}


def commands(cycles):
    return [command for action in ('previous', 'next') * cycles
            for command in ('PANEL', 'PRESS ' + action, 'STATUS', 'DIAG', 'PANEL')]


def panel_bindings(sampling, operations, require):
    """Bind each PRESS to its own ring delta, including live completed prefixes.

    The caller validates every operation against its same-boot/session wire audit.
    An aggregate delta cannot exclude a missing refresh offset by an extra turn.
    """
    require(type(sampling['schema']) is int and sampling['schema'] == 2,
            'Sampling requires per-turn PANEL witnesses')
    samples = sampling['observations']
    index = next(i for i, op in enumerate(operations)
                 if op['request_id'] == sampling['initial']['request_id']) + 1
    bindings, previous = {}, None
    for offset, sample in enumerate(samples):
        ops = operations[index + 5 * offset:index + 5 * (offset + 1)]
        require(len(ops) == 5 and [op['command'] for op in ops] ==
                ['PANEL', 'PRESS ' + ('previous', 'next')[offset % 2], 'STATUS', 'DIAG', 'PANEL'],
                'Sampling PANEL operations differ from exact per-turn order')
        before, after = (decode_panel_ring(op['responses'][0]) for op in (ops[0], ops[4]))
        require(previous is None or before == previous, 'Unaccounted PANEL refresh between turns')
        previous = after
        require((after['next_sequence'] - before['next_sequence']) & 0xffffffff == 1,
                'Dropped or added PANEL refreshes')
        require(after['entries'] and after['entries'][-1]['sequence'] == before['next_sequence'],
                'Missing contiguous PANEL sequence')
        entry = after['entries'][-1]
        require(after['entries'] == (before['entries'] + [entry])[-31:],
                'PANEL history changed or dropped')
        require(ops[3]['request_id'] == sample['request_id'] and
                ops[1]['request_id'] == sample['request_id'] - 2 and
                ops[2]['responses'] == [sample['status']] and
                ops[3]['responses'] == [sample['diagnostics']],
                'PANEL sample differs from ordered PRESS/STATUS/DIAG')
        require(entry['reason'] == 'reader' and entry['outcome'] == 'accepted' and
                not entry['duration_saturated'] and entry['mode'] in PANEL_CLASSES,
                'Unsupported PANEL reader refresh')
        identifier = ops[1]['request_id']
        require(identifier not in bindings, 'Ambiguous PANEL PRESS')
        bindings[identifier] = PANEL_CLASSES[entry['mode']]
    return bindings


def validate_cycles(value, require):
    require(type(value) is int and (value == 0 or 20 <= value <= 100), 'Latency cycles must be 0 or 20..100')
    return value


def audit_bound(plan, cycles, stages, stage_actions, validate_plan, require):
    """Reserve the fixed journey's worst-case wire slots before any connection.

    Library selection is observed on device. Bound its possible starting index
    at both ends, without guessing a selection or injecting positioning presses.
    """
    validate_plan(plan)
    validate_cycles(cycles, require)
    presses = sum(max(len(stage_actions(name, {stage: (None, {'library_selected': index})
                       for stage in stages}, plan)) for index in (0, plan['library_count'] - 1))
                  for name in stages)
    return 6 + 4 * len(stages) + 4 * presses + 24 * cycles


def check_sample(action, result, terminal, before_generation, seen, plan, install,
                 *, require, anchor, check_stage):
    """A known adjacent same-spine pair, with exact return after every cycle."""
    require(action in ('previous', 'next'), 'Unknown sampling action')
    s, d = result
    check_stage('primary_next', s, d, plan, install)
    expected = seen['primary_open' if action == 'previous' else 'primary_next'][1]
    require(anchor(d) == anchor(expected) and d['opening'] == 0 and
            s['ready'] == 1 and s['capture'] == 0, 'Warm navigation changed its known anchor/readiness')
    require(type(terminal) is str and re.fullmatch('RENDER_RETURN gen=(0|[1-9][0-9]*)', terminal),
            'Warm navigation did not render; NO_VISUAL_CHANGE cannot count as a sample')
    generation = int(terminal.split('=')[1])
    require(s['gen'] >= generation > before_generation, 'Warm navigation did not publish a fresh generation')


def validate(sampling, seen, stages, operations, plan, install,
             *, require, exact, observation, anchor, check_stage):
    exact(sampling, ('schema', 'stage', 'cycles', 'initial', 'observations'))
    require(type(sampling['schema']) is int and sampling['schema'] == 2 and sampling['stage'] == 'primary_next',
            'Unknown sampling schema/stage')
    cycles = validate_cycles(sampling['cycles'], require)
    require(cycles > 0, 'Empty sampling declaration')
    initial = sampling['initial']
    exact(initial, ('status', 'diagnostics', 'request_id'))
    stage = next(stage for stage in stages if stage['name'] == 'primary_next')
    require(initial == {name: stage[name] for name in initial}, 'Sampling origin differs from original primary_next')
    require(seen['primary_open'][1]['actual_spine'] == seen['primary_next'][1]['actual_spine'],
            'Warm sampling needs an already observed same-spine pair')
    observations = sampling['observations']
    require(type(observations) is list and len(observations) == 2 * cycles, 'Missing bounded sampling observations')
    panel_bindings(sampling, operations, require)
    operations = [op for op in operations if op['command'] != 'PANEL']
    index = next(i for i, operation in enumerate(operations) if operation['request_id'] == initial['request_id']) + 1
    generation = seen['primary_next'][0]['gen']
    for offset, sample in enumerate(observations):
        exact(sample, ('action', 'status', 'diagnostics', 'request_id'))
        action = ('previous', 'next')[offset % 2]
        triple = operations[index:index + 3]
        require(len(triple) == 3 and sample['action'] == action and
                [operation['command'] for operation in triple] == ['PRESS ' + action, 'STATUS', 'DIAG'] and
                triple[-1]['request_id'] == sample['request_id'] and
                triple[1]['responses'] == [sample['status']] and
                triple[2]['responses'] == [sample['diagnostics']], 'Sampling observation differs from exact wire operations')
        result = observation(sample['status'], sample['diagnostics'])
        check_sample(action, result, triple[0]['responses'][-1], generation, seen, plan, install,
                     require=require, anchor=anchor, check_stage=check_stage)
        generation = result[0]['gen']
        index += 3
    # The following original chapter turn must remain newer than the sampled
    # return, not merely newer than the retained original primary_next stage.
    terminal = operations[index]['responses'][-1]
    require(re.fullmatch('RENDER_RETURN gen=(0|[1-9][0-9]*)', terminal) and
            seen['primary_next2'][0]['gen'] >= int(terminal.split('=')[1]) > generation,
            'Chapter publication regressed after warm sampling')


def run(report, context, seen, plan, install, press, request, request_id,
        *, require, exact, observation, anchor, check_stage):
    context.update(phase='sampling-precondition', stage='primary_next', command=None)
    require(seen['primary_open'][1]['actual_spine'] == seen['primary_next'][1]['actual_spine'],
            'Warm sampling needs an already observed same-spine pair')
    report['sampling']['initial'] = {key: report['stages'][-1][key]
                                    for key in ('status', 'diagnostics', 'request_id')}
    generation = seen['primary_next'][0]['gen']
    actions = ('previous', 'next') * report['sampling']['cycles']
    previous_panel = None
    for action in actions:
        before_panel = request('PANEL')[0]
        decode_panel_ring(before_panel)
        require(previous_panel is None or before_panel == previous_panel,
                'Unaccounted PANEL refresh between turns')
        press(action)
        terminal = report['operations'][-1]['responses'][-1]
        status, diagnostics = request('STATUS')[0], request('DIAG')[0]
        sample = {'action': action, 'status': status, 'diagnostics': diagnostics,
                  'request_id': request_id()}
        report['sampling']['observations'].append(sample)
        context.update(phase='sampling-observation', command=None)
        result = observation(status, diagnostics)
        check_sample(action, result, terminal, generation, seen, plan, install,
                     require=require, anchor=anchor, check_stage=check_stage)
        generation = result[0]['gen']
        previous_panel = request('PANEL')[0]
        # Validate the completed prefix before sending any more device input.
        panel_bindings(report['sampling'], report['operations'], require)


def request_with_latency(client, command, stage, actions, deadline, monotonic, require):
    action = None
    if command.startswith('PRESS '):
        action = {'request_id': client.request_id + 1, 'stage': stage,
                  'action': command.split()[1], 'started': None,
                  'finished': None, 'telemetry': []}
        actions.append(action)
        action['started'] = monotonic()
    try:
        replies = client.request(command, capture_deadline=deadline)
        # ProtocolClient returns only after validating all three ordered
        # replies. This wrapper endpoint excludes following STATUS/DIAG.
        if action is not None:
            require(type(replies) is list and len(replies) == 3 and
                    replies[:2] == ['ACCEPTED', 'CONSUMED'] and
                    type(replies[2]) is str and
                    re.fullmatch('(RENDER_RETURN|NO_VISUAL_CHANGE) gen=(0|[1-9][0-9]*)', replies[2]),
                    'Wrong ordered terminal PRESS replies')
            action['finished'] = monotonic()
    finally:
        if action is not None:
            action['telemetry'] = [{'tag': record['tag'], 'monotonic': record['monotonic']}
                for record in getattr(client, 'press_telemetry', ())
                if (record['boot'], record['session'], record['request_id']) ==
                   (client.receipt()['protocol']['boot'], client.receipt()['protocol']['session'], action['request_id'])]
    return replies
