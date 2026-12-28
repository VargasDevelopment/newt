"""Current resource limits, their latest records and the base-commit check; never writes a baseline.

The baseline holds each ceiling and floor with only its latest record. Git keeps
the history: `changes` compares a baseline with the one at its base commit, so a
limit moves only with a fresh record (docs/CODE_HEALTH.md "Memory policy").
Records are review metadata, not cryptographic approval or execution proof.
"""
import re

from freeink_sdk_routes import FIRMWARE_BUILD

# The one firmware build.
VARIANTS = (FIRMWARE_BUILD,)
# Private Hub builds: the same build with the hub feature, with limits of
# its own. Never among VARIANTS, so nothing that ships can meet it.
HUB_VARIANT = FIRMWARE_BUILD + "-hub"
# The Hub build without DEV USB. Only its flash ceiling is its own.
HUB_FOUNDER_VARIANT = HUB_VARIANT + "-founder"
HUB_VARIANTS = (HUB_VARIANT, HUB_FOUNDER_VARIANT)
RESOURCE_VARIANTS = (*VARIANTS, *HUB_VARIANTS)
APP_PARTITION_CAPACITY = 0x770000
# Owner-set stability floors in bytes; null means not yet derived from measured need.
FLOORS = ("reading_heap_min_free_bytes", "reading_heap_exception_min_free_bytes", "loop_stack_min_free_bytes")
RECORD = ("source_revision", "before", "after", "reason", "reviewer")


def usable_flash(capacity):
    # Integer ceil of ten percent, then ceil to one flash-sector boundary.
    reserve = ((capacity + 9) // 10 + 4095) // 4096 * 4096
    return capacity - reserve


def text(value):
    return isinstance(value, str) and bool(value.strip())


def size(value):
    """Bytes, or null for a floor not yet derived."""
    return value is None or (type(value) is int and value >= 0)


def ceilings(budgets):
    """Flash, RAM, the lent range if any and every selected stack ceiling as one flat map."""
    lent = {"wifi_lent_bytes": budgets["wifi_lent_bytes"]} if "wifi_lent_bytes" in budgets else {}
    return {"flash_bytes": budgets["flash_bytes"], "ram_bytes": budgets["ram_bytes"], **lent, **budgets["stack_bytes"]}


def own_ceilings(resources, variant):
    """The ceilings recorded under this variant's name. Founder's are the Hub's,
    recorded there, apart from flash."""
    if variant not in resources:
        return {}
    values = ceilings(resources[variant])
    return {"flash_bytes": values["flash_bytes"]} if variant == HUB_FOUNDER_VARIANT else values


def limits(baseline):
    """Every ceiling and floor by name; stack keys hold '::', so names never collide."""
    values = {**ceilings(baseline["resources"][FIRMWARE_BUILD]), **baseline["floors"]}
    # Hub ceilings are named apart, so no Hub limit can stand for a default one.
    for variant in HUB_VARIANTS:
        values.update({f"{variant} {name}": value
                       for name, value in own_ceilings(baseline["resources"], variant).items()})
    return values


def hub_limit(name):
    return name.startswith(tuple(variant + " " for variant in HUB_VARIANTS))


def validate_records(baseline):
    """Each limit carries exactly one record that ends at its current value."""
    floors, records = baseline.get("floors"), baseline.get("records")
    if not isinstance(floors, dict) or set(floors) != set(FLOORS) or not all(map(size, floors.values())):
        raise ValueError("Invalid memory floors")
    values = limits(baseline)
    if not isinstance(records, dict) or set(records) != set(values):
        raise ValueError("Each ceiling and floor needs exactly one record")
    for name, record in records.items():
        approval = isinstance(record, dict) and "owner_approval" in record
        if (not isinstance(record, dict) or set(record) != set(RECORD) | ({"owner_approval"} if approval else set())
                or not re.fullmatch("[0-9a-f]{40}", str(record["source_revision"]))
                or not text(record["reason"]) or not text(record["reviewer"])
                or (approval and not text(record["owner_approval"])) or not size(record["before"])):
            raise ValueError(f"Invalid limit record: {name}")
        if record["after"] != values[name]:
            raise ValueError(f"{name}: its record ends at {record['after']}, not the current {values[name]}")


# The pre-NEWT-69 stack keys that the record format renamed to their real paths.
V1_STACK_PREFIXES = {"firmware/main.cpp::": "rust/firmware/native/entry.cpp::",
                     "src/xml_budget.cpp::": "rust/target-expat/native/xml_budget.cpp::"}


def v1_limits(base):
    """A pre-NEWT-69 baseline's live limits under the current names."""
    floors = base["flash_policy"]["floors"]
    budgets = base["resources"][FIRMWARE_BUILD]
    stacks = {}
    for key, value in budgets["stack_bytes"].items():
        prefix = next((old for old in V1_STACK_PREFIXES if key.startswith(old)), None)
        stacks[V1_STACK_PREFIXES[prefix] + key[len(prefix):] if prefix else key] = value
    return {**ceilings({**budgets, "stack_bytes": stacks}),
            **(floors["updates"][-1]["after"] if floors["updates"] else floors["anchor"])}


# Hub stack keys whose function the source no longer has, each with the key that
# replaced it, or None. Only these exact names may leave, and only with the
# replacement present, and none may come back. Retiring another key is another
# reviewed change here.
P256 = f"{HUB_VARIANT} rust/salamander/board/native/p256.h::"
RETIRED_HUB = {
    P256 + "bool nb_p256_sign(const uint8_t*, const uint8_t*, int (*)(void*, unsigned char*, std::size_t), void*, uint8_t*)":
        P256 + "bool nb_p256_sign(const uint8_t*, const uint8_t*, nb_p256_fill, void*, nb_p256_fill, void*, uint8_t*)",
    P256 + "int p256::blind(void*, unsigned char*, std::size_t)": None,
}


def retired(name, new):
    return name in RETIRED_HUB and (RETIRED_HUB[name] is None or RETIRED_HUB[name] in new)


def changes(base, head, hub=False):
    """Failures for limits that moved since BASE without a fresh matching record.

    The default limits are checked against main. The Hub limits have a separate history,
    so they are checked against each first parent (code_health.base_failures)."""
    # A pre-NEWT-69 base has no records to compare, so it may only meet the
    # migration itself: every live value unchanged. A branch still built on one
    # must move onto main before it changes a limit.
    if base.get("version") == 1:
        if hub:
            return [f"{name}: a pre-record base cannot add a Hub limit" for name in sorted(limits(head)) if hub_limit(name)]
        return [] if v1_limits(base) == {name: value for name, value in limits(head).items()
                                                 if not hub_limit(name)} else [
            "Limits differ from a pre-record base; update your branch onto main before changing limits"]
    old, new, failures = limits(base), limits(head), []
    for name in sorted(name for name in old.keys() | new.keys() if hub_limit(name) == hub):
        if name not in new:
            if hub and retired(name, new):
                continue
            failures.append(f"{name}: a limit cannot be removed")
            continue
        if hub and name in RETIRED_HUB and name not in old and any(map(hub_limit, old)):
            failures.append(f"{name}: a retired limit cannot come back")
            continue
        record, before = head["records"][name], old.get(name)
        if name in old and new[name] == before:
            if record != base["records"][name]:
                failures.append(f"{name}: its record changed but its value did not")
        elif record["before"] != before:
            failures.append(f"{name}: changed from {before} to {new[name]}, so its record must run from {before}")
        elif name in FLOORS and "owner_approval" not in record:
            failures.append(f"{name}: a floor moves only with a record naming the owner's approval")
    return failures


def adoption_failures(base, baseline, variant, report):
    """At adoption the fresh verified build must measure every ceiling raised or added since BASE.

    Later commits measure different source, so only adoption binds a record to
    its measurement."""
    # A base before this variant holds no ceiling for it, so every one of its own is added.
    old = own_ceilings(base["resources"], variant)
    measured = ceilings({**report, "stack_bytes": {key: frame["bytes"] for key, frame in report["stack_bytes"].items()}})
    return [f"{variant} {key}: raised ceiling {ceiling} is not the adopted measurement {measured.get(key)}"
            for key, ceiling in own_ceilings(baseline["resources"], variant).items()
            if ceiling > old.get(key, -1) and ceiling != measured.get(key)]
