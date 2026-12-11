"""Render the committed What's new notes for each release target."""
import re

from bench_candidate import require
from device_profiles import PROFILES

WHATS_NEW = 'rust/device-ui/whats_new_notes.h'
# Fixes-only updates reuse this line; its text alone cannot identify an old entry.
STANDARD_NOTE = 'Various smaller enhancements.'
QUOTED = r'"((?:[^"\\\n]|\\["\\])*)"'
NOTE = re.compile(r'\s*(\{?)' + QUOTED + r'\s*(,|}},)\s*(?:// target=([a-z0-9-]+))?\s*')


def whats_new(header, target):
    """Read the same one-line entries as the firmware generator, newest first."""
    _, start, body = header.partition('kWhatsNew[] = {')
    body, end, _ = body.partition('};')
    require(start and end, f'{WHATS_NEW} has no complete notes array')
    updates, notes, changes = [], [], 0
    date = None
    for line in body.splitlines():
        if not line.strip():
            continue
        match = NOTE.fullmatch(line)
        require(match is not None, f'{WHATS_NEW} has an invalid note line: {line!r}')
        opening, text, closing, only = match.groups()
        text = re.sub(r'\\(.)', r'\1', text)
        if date is None:
            require(opening and closing == ',' and only is None, f'{WHATS_NEW} has an invalid date')
            date = text
            continue
        require(bool(opening) == (changes == 0) and (only is None or only in PROFILES),
                f'{WHATS_NEW} has an invalid change line')
        changes += 1
        if only is None or only == target:
            notes.append(text)
        if closing == '}},':
            require(1 <= changes <= 6, f'{WHATS_NEW} needs one to six changes per date')
            if notes:
                updates.append((date, notes))
            date, notes, changes = None, [], 0
    require(date is None, f'{WHATS_NEW} has an incomplete entry')
    return updates


def announced(releases, profile):
    """What's new lines already published for this target, including pre-target X3 notes."""
    shown = set()
    heading = f'## {profile.name}\n'
    for release in releases:
        body = (release['body'] or '').replace('\r\n', '\n')
        sections = re.split(r'(?=^## )', body, flags=re.MULTILINE)
        for section in sections:
            if section.startswith(heading):
                prefix = "### What's new\n"
            elif profile.legacy_release_alias and section.startswith("## What's new\n"):
                prefix = "## What's new\n"
            else:
                continue
            if match := re.search(r'^' + re.escape(prefix) + r'(.*?)(?=^### |\Z)', section,
                                  re.MULTILINE | re.DOTALL):
                shown.update(re.findall(r'^- (.+)$', match[1], re.MULTILINE))
    return shown


def render_notes(targets, header, published, previous, night):
    sections = []
    for target in targets:
        identity = target.identity
        sections.append(f'## {target.profile.name}\n')
        if not night:
            shown = announced(published, target.profile)
            news = []
            for index, (_, lines) in enumerate(whats_new(header, target.profile.id)):
                current = any(line not in shown for line in lines) or (index == 0 and lines == [STANDARD_NOTE])
                news.extend(line for line in lines if line not in shown or (line == STANDARD_NOTE and current))
            if news:
                sections.append("### What's new\n\n" + ''.join(f'- {line}\n' for line in dict.fromkeys(news)))
        sections.append('### This build\n\n'
                        f'- Version: {identity.version}\n'
                        f'- Source commit: {target.commit}\n'
                        f'- Build ID: {identity.build}\n'
                        f'- {target.asset_names[0]}: {identity.size:,} bytes, SHA-256 {identity.sha256}\n')
    present = {target.profile.id for target in targets}
    absent = []
    for profile in PROFILES.values():
        if profile.id not in present:
            version = previous.get(profile.id)
            latest = f' The latest for {profile.name} is {version}.' if version else ''
            absent.append(f'{profile.name}: not in this release.{latest}\n')
    if absent:
        sections.append('## Other devices\n\n' + '\n'.join(absent))
    return '\n'.join(sections)
