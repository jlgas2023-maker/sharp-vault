#!/bin/bash
# The launch, in order. You run this; every step shows what it will do and waits for
# you to type yes. Safe to run again: finished steps are skipped or re-checked.
# Not included on purpose: collect_fees.sh and crank.sh.
# The last step makes the program immutable. It is irreversible and asks you to type
# MAKE IMMUTABLE. It only runs once the verified-build record is on chain.
set -e
cd "$(dirname "$0")"
./1_token.sh
./2_deploy.sh
# The verified-build record does not hold up the launch: if it stops, the rest goes on
# and you run ./launch/2b_verify.sh again later, then ./launch/7_make_immutable.sh.
VERIFIED=1
./2b_verify.sh || { VERIFIED=""; echo "NOTE: step 2b (verified build record) did not finish. Run ./launch/2b_verify.sh again, then ./launch/7_make_immutable.sh."; }
./3_init.sh
./4_pool.sh
./4b_lp_position.sh
./5_lock_lp.sh
./6_verify.sh
if [ -n "$VERIFIED" ]; then ./7_make_immutable.sh
else echo "Step 7 (make the program immutable) was NOT run because step 2b did not finish. Run ./launch/2b_verify.sh, then ./launch/7_make_immutable.sh."; fi
