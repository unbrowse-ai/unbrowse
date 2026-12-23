#!/bin/sh
set -eu
python3 -I -m unittest discover -s unbrowse-sdk/python/tests -p test_launch.py
echo PYTHON_LAUNCH_OK
