from pathlib import Path

text = Path('README.md').read_text()
credit = 'Sponsored by <a href="https://babysittr.app"><strong>Babysittr</strong></a> (<a href="https://babysittr.app">babysittr.app</a>)'
intro = '<h1 align="center">Unbrowse</h1>\n\n<p align="center">\n  '
assert text.count(credit) == 1 and text.startswith(intro + credit), 'Expected one linked Babysittr sponsor credit directly under the Unbrowse title'
print('Verified one linked Babysittr sponsor credit immediately after the title')
