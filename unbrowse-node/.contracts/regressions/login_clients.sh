#!/bin/sh
set -eu
case "$1" in
  python) cd ../unbrowse-sdk/python; PYTHONPATH=src python3 -m unittest discover -s tests -p test_client.py -k test_logins ;;
  typescript) cd ../unbrowse-sdk/typescript; npm run build; node --test --test-name-pattern='logins ' test/client.test.mjs ;;
  *) exit 2 ;;
esac
echo "$1 login queries verified"
