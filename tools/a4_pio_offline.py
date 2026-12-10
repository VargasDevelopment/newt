"""Loaded as sitecustomize by the A4 build's Python processes."""

import sys


def reject_network(event, args):
    if event in ('socket.connect', 'socket.getaddrinfo'):
        raise RuntimeError('Offline A4 build attempted network access')


sys.addaudithook(reject_network)

from platformio.package.manager.base import BasePackageManager

original_install = BasePackageManager._install


def offline_install(self, spec, *args, **kwargs):
    # FreeInk libraries are registered directly from the verified project copy.
    if (self.ensure_spec(spec).uri or '').startswith('symlink://'):
        return original_install(self, spec, *args, **kwargs)
    installed = self.get_package(spec)
    if installed is None:
        raise RuntimeError(f'Offline A4 build requires a local package: {spec}')
    return installed


BasePackageManager._install = offline_install
