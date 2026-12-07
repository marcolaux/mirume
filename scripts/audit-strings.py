#!/usr/bin/env python3
# Lists user-facing string literals in the develop, export and publishing UI
# that have no Localizable.xcstrings key, or no German translation.
# Run from the repository root: python3 scripts/audit-strings.py
# Interpolations with nested parentheses ("\\(Int(x))") are reported as missing
# even when their %lld form exists: check those by hand.
import re, json, glob, sys
cat = json.load(open('App/Mirume/Resources/Localizable.xcstrings'))['strings']
files = glob.glob('App/Mirume/Develop/**/*.swift', recursive=True) + glob.glob('App/Mirume/UI/Develop/*.swift') \
    + ['App/Mirume/Services/ImmichPublishService.swift','App/Mirume/Services/ImmichAlbumService.swift',
       'App/Mirume/Services/LocalAlbumService.swift','App/Mirume/Services/TagSidecars.swift',
       'App/Mirume/UI/ImmichPublishSection.swift','App/Mirume/UI/TextAlert.swift','App/Mirume/UI/ActivityView.swift',
       'App/Mirume/UI/SidebarView.swift','App/Mirume/UI/FilterBar.swift','App/Mirume/UI/ScopeChipRow.swift',
       'App/Mirume/UI/SettingsView.swift','App/Mirume/UI/LibraryDetailView.swift',
       'App/Mirume/UI/Grid/AssetGridController.swift','App/Mirume/UI/Inspector/TagEditor.swift',
       'App/Mirume/UI/Inspector/MetadataInspectorView.swift','App/Mirume/Model/LibraryModel.swift']
pats = [
 r'String\(localized:\s*"((?:[^"\\]|\\.)*)"',
 r'\bText\(\s*"((?:[^"\\]|\\.)*)"',
 r'\bLabel\(\s*"((?:[^"\\]|\\.)*)"',
 r'\bButton\(\s*"((?:[^"\\]|\\.)*)"',
 r'\bToggle\(\s*"((?:[^"\\]|\\.)*)"',
 r'\bPicker\(\s*"((?:[^"\\]|\\.)*)"',
 r'\bToolSection\(title:\s*"((?:[^"\\]|\\.)*)"',
 r'\bEditSlider\(\s*label:\s*"((?:[^"\\]|\\.)*)"',
 r'\.help\(\s*"((?:[^"\\]|\\.)*)"',
 r'\bSection\(\s*"((?:[^"\\]|\\.)*)"',
 r'\bLabeledContent\(\s*"((?:[^"\\]|\\.)*)"',
 r'\bDisclosureGroup\(\s*"((?:[^"\\]|\\.)*)"',
 r'\bTextField\(\s*"((?:[^"\\]|\\.)*)"',
 r'title:\s*"((?:[^"\\]|\\.)*)"',
]
found = {}
for f in files:
    for n, line in enumerate(open(f), 1):
        if line.strip().startswith('//') or line.strip().startswith('///'): continue
        for p in pats:
            for m in re.finditer(p, line):
                t = m.group(1)
                found.setdefault(t, []).append(f"{f.split('/')[-1]}:{n}")
def key(t):
    # swift interpolation -> catalog format
    return re.sub(r'\\\((.*?)\)', '%@', t)
missing = []
nodl = []
for t, locs in sorted(found.items()):
    if not t.strip() or t in ('', ' '): continue
    k = t
    interp = '\\(' in t
    if interp:
        # try %lld and %@ variants
        cands = [re.sub(r'\\\(.*?\)', '%lld', t), re.sub(r'\\\(.*?\)', '%@', t)]
        k = next((c for c in cands if c in cat), cands[1])
    if k not in cat:
        missing.append((k, locs[0], interp))
    else:
        loc = cat[k].get('localizations', {})
        if 'de' not in loc:
            nodl.append((k, locs[0]))
print("MISSING KEYS", len(missing))
for k, l, i in missing: print("  ", repr(k), l, "(interp)" if i else "")
print("NO DE", len(nodl))
for k, l in nodl: print("  ", repr(k), l)
