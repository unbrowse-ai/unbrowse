#!/bin/sh
# A devalue flat-reference embedded JSON state table unpacks into nested JSON through the shared reader,
# while ordinary JSON arrays with numeric fields remain untouched.
set -u
here="$(CDPATH= cd "$(dirname "$0")" && pwd)"
exec sh "$here/learn_test.sh" trace::tests::a_devalue_embedded_state_table_is_unpacked_and_normal_arrays_stay_untouched
