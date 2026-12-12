from pathlib import Path
text = Path('README.md').read_text()
credit = 'Sponsored by <a href="https://github.com/unbrowse-ai/unbrowse/discussions/266"><strong>Babysittr</strong></a>'
assert text.count(credit) == 1 and credit in text.split('## Why Unbrowse?')[0], 'Missing single linked Babysittr sponsor credit in README intro'
print('Verified one linked Babysittr sponsor credit above Why Unbrowse')
