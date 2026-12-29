#!/bin/bash
# The launch, in order. You run this; every step shows what it will do and waits for
# you to type yes. Safe to run again: finished steps are skipped or re-checked.
# Not included on purpose: collect_fees.sh and crank.sh.
# The program goes on chain first, so that the token, the vault and the pool (steps 1,
# 3 and 4) follow each other without a wait in between. Do not stop between those
# three: see "If someone makes the pool first" in README.md.
# Step 4 locks the pool position for good (type LOCK FOREVER). The last step makes the
# program immutable (type MAKE IMMUTABLE); it runs only once the verified-build record
# is on chain.
set -e
cd "$(dirname "$0")"
./2_deploy.sh
# The verified-build record does not hold up the launch: if it stops, the rest goes on
# and you run ./launch/2b_verify.sh again later, then ./launch/7_make_immutable.sh.
VERIFIED=1
./2b_verify.sh || { VERIFIED=""; echo "NOTE: step 2b (verified build record) did not finish. Run ./launch/2b_verify.sh again, then ./launch/7_make_immutable.sh."; }
./1_token.sh
./3_init.sh
./3b_lookup_table.sh
./4_pool.sh
./4b_lp_position.sh
./5_lock_lp.sh
./6_verify.sh
if [ -n "$VERIFIED" ]; then ./7_make_immutable.sh
else echo "Step 7 (make the program immutable) was NOT run because step 2b did not finish. Run ./launch/2b_verify.sh, then ./launch/7_make_immutable.sh."; fi
