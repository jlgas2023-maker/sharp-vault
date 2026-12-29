#!/bin/bash
# The launch, in order. You run this; every step shows what it will do and waits for
# you to type yes. Safe to run again: finished steps are skipped or re-checked.
# Not included on purpose: collect_fees.sh, crank.sh and 7_make_immutable.sh.
set -e
cd "$(dirname "$0")"
./1_token.sh
./2_deploy.sh
./3_init.sh
./4_pool.sh
./5_lock_lp.sh
./6_verify.sh
