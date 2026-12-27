#!/usr/bin/env python3
"""Print a preview's INSTALL.md: the template with its versions and commits.

    install-md.py TEMPLATE MANIFEST VERSION FERESTRE-COMMIT CLIENT-COMMIT
"""
import json
from pathlib import Path
import re
import sys

template, manifest, version, ferestre, client = sys.argv[1:]
manifest = json.loads(Path(manifest).read_text())
components = manifest['inputs']['components']
values = {
    'VERSION': version, 'BASE': re.split('[-+]', version)[0], 'RUN': str(manifest['run_id']),
    'FERESTRE': ferestre, 'CLIENT': client,
    'PROTON': components['proton']['commit'], 'WINE': components['wine']['commit'],
}
# People paste commands from this text.
SHAPES = {'VERSION': r'[0-9][A-Za-z0-9.+-]*', 'BASE': r'[0-9][A-Za-z0-9.]*', 'RUN': '[1-9][0-9]*'}
for name, value in values.items():
    if not re.fullmatch(SHAPES.get(name, '[0-9a-f]{40}'), value):
        sys.exit(f'!! not a value for @{name}@: {value!r}')
print(re.sub('@([A-Z]+)@', lambda found: values[found[1]], Path(template).read_text()), end='')
