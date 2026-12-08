#!/bin/sh
# The walk's check line is the door's press, and a rebuild from exchanges keeps that press.
# Passes only when both named tests ran and passed. One cargo filter is not enough: a short
# name matches nothing and cargo still exits 0.
set -u
root="$(cd "$(dirname "$0")/../.." && pwd)"
fail=0
for name in \
  graph::tests::a_doors_press_is_the_walks_check_line \
  client::tests::a_rebuild_keeps_the_press_the_door_recorded
do
  sh "$root/.contracts/regressions/learn_test.sh" "$name" || fail=1
done
if [ "$fail" -ne 0 ]; then
  echo "DOOR_PRESS_LEARN_FAIL"
  exit 1
fi
echo "DOOR_PRESS_LEARN_OK"
