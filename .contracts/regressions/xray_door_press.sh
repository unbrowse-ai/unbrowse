#!/bin/sh
# The x-ray door node names a recorded press, and a door with none does not say it pressed.
set -eu
root="$(cd "$(dirname "$0")/../.." && pwd)"
cd "$root"
python3 -I scripts/xray/test_route_graph.py Doors.test_the_door_is_a_node_of_its_own_and_gives_its_credential Doors.test_a_recorded_press_is_how_the_door_gives_its_credential
echo "XRAY_DOOR_PRESS_OK"
