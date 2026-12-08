#!/bin/sh
# A session reference fills through fill_inputs: live bytes on its own site, a missing reference named in the error,
# and a later step that does not send the write.
cd "$(dirname "$0")/../.." || exit 1
export CARGO_TARGET_DIR="$PWD/.contract-runs/vault-target"
# The red was compiled without an incremental cache. Keep that, so a qualify does not
# rewrite a query cache onto a full disk.
export CARGO_INCREMENTAL=0
exec "$(dirname "$0")/node_test.sh" vault::tests::a_session_reference_fills_its_own_site_through_fill_inputs
