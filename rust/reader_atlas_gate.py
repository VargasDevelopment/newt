"""Use the same focused atlas recipe on the aggregate's canonical source snapshot."""
import importlib.util
import json
import uuid

from rust_gate_families import READER_ATLAS_CAMPAIGNS


def campaign_controls(recipe, campaign):
    # Spread the more expensive unit-test builds independently of the host controls.
    offset = READER_ATLAS_CAMPAIGNS.index(campaign)
    return [
        control['name']
        for name in ('controls.json', 'unit_controls.json')
        for control in json.loads((recipe / name).read_text())[offset::len(READER_ATLAS_CAMPAIGNS)]
    ]


def check(gate, snapshot, positive_only, *, campaign=None):
    recipe = snapshot / 'rust/tests/reader_atlas'
    path = recipe / 'gate.py'
    spec = importlib.util.spec_from_file_location('reader_atlas_focused', path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module.run_gate(
        gate.ROOT, gate.SCRATCH / ('reader-atlas-' + uuid.uuid4().hex),
        source_root=snapshot / 'rust', positive_only=positive_only,
        only=campaign_controls(recipe, campaign) if campaign else None,
        controls_only=campaign is not None,
    )
