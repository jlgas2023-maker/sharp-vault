# Shared by crank.sh and collect_fees.sh. Sourced after common.sh, not run.
A=$(tool addresses "$SHARP_MINT" "$LEG_MINTS" "$PROGRAMS"); VAULT=$(field "$A" VAULT)
IFS=, read -ra MINTS <<< "$LEG_MINTS"; IFS=, read -ra NAMES <<< "$LEG_NAMES"
max() { python3 -c "import sys; print(max(int(sys.argv[1]), int(sys.argv[2])))" "$1" "$2"; }
min() { python3 -c "import sys; print(min(int(sys.argv[1]), int(sys.argv[2])))" "$1" "$2"; }
impact_ok() { python3 -c "import sys; sys.exit(0 if abs(float(sys.argv[1]))*100 <= float(sys.argv[2]) else 1)" "$1" "$2"; }
# prepare SLOT "VAULT INFO" OUT_FILE
# Works out one swap for a slot from the vault's state (the K=V lines of vault_info).
# Returns 0 with NAME, AMOUNT, OUT, MIN, FLOOR_MIN, ROUTE and IMPACT set and Jupiter's
# swap instruction written to OUT_FILE. Returns 1, after saying why, when the slot
# waits. Nothing is sent here.
#
# Sizes. A stock swap is never under MIN_SWAP (0.2 SOL): the program refuses anything
# smaller, so that every stock swap is big enough to reset that stock's price floor.
# A burn or pool-liquidity swap is all the slot may spend, or the pool's cap if that
# is less: the program refuses under half of that, so a dust swap cannot use up the
# wait the two slots share.
prepare() {
  local s="$1" info="$2" file="$3" owed min_swap min_pool pool need pi cap floor dest out_mint
  rm -f "$file" "$file.q"
  owed=$(field "$info" "OWED$s"); min_swap=$(field "$info" MIN_SWAP); min_pool=$(field "$info" MIN_POOL_SWAP); pool=$(field "$info" POOL)
  need=$min_swap
  if [ "$s" = 5 ]; then NAME="SHARP (buy and burn)"; out_mint="$SHARP_MINT"; dest=$(field "$A" VAULT_SHARP); need=$min_pool
  elif [ "$s" = 6 ]; then NAME="SHARP (pool liquidity)"; out_mint="$SHARP_MINT"; dest=$(field "$A" LP_SHARP); need=$((min_pool * 2))
  else NAME="${NAMES[$s]}"; out_mint="${MINTS[$s]}"; dest=$(field "$A" "VAULT_LEG$s"); fi
  if [ "$owed" -lt "$need" ]; then
    echo "slot $s $NAME: $owed lamports waiting, under the $need minimum. It waits for more fees; the SOL stays in the vault."
    return 1
  fi
  # Slot 6 swaps half; the program sets the other half aside to go into the pool with it.
  AMOUNT=$owed; [ "$s" != 6 ] || AMOUNT=$((owed / 2))
  if [ "$s" -ge 5 ]; then
    # Priced off the SHARP/SOL pool itself: at most 0.25% of the pool's SOL per swap,
    # and no worse than 1.5% under the pool's price. MAX_LAMPORTS is not applied
    # here: the program refuses less than half of this amount.
    pi=$(pool_info "$pool") || return 1; cap=$(field "$pi" POOL_CRANK_CAP); floor=$(field "$pi" POOL_FLOOR_RATE)
    [ "$AMOUNT" -le "$cap" ] || { echo "slot $s $NAME: $AMOUNT lamports waiting, this swap takes $cap (0.25% of the pool's SOL); run again for the rest"; AMOUNT=$cap; }
    if [ "$AMOUNT" -lt "$min_pool" ]; then echo "slot $s $NAME: the pool is too small for a swap right now, skipped"; return 1; fi
    if [ "$(field "$pi" POOL_FEE_NOW_BPS_X100)" -gt 12500 ]; then
      echo "slot $s $NAME: the pool fee is $(field "$pi" POOL_FEE_NOW_BPS_X100)/1000000 right now, above what the program's floor allows (the opening fee has not stepped down yet, or the fee was raised). Waiting; the SOL stays in the vault."
      return 1
    fi
    quote "$WSOL" "$out_mint" "$AMOUNT" "$file.q" || { echo "slot $s $NAME: no Jupiter quote right now. It waits; the SOL stays in the vault."; return 1; }
  else
    floor=$(field "$info" "FLOOR_RATE$s")
    [ -z "${MAX_LAMPORTS:-}" ] || [ "$AMOUNT" -le "$MAX_LAMPORTS" ] || AMOUNT=$(max "$MAX_LAMPORTS" "$min_swap")
    # Smaller swaps until the price impact is under MAX_IMPACT_PCT, but never under
    # MIN_SWAP. At exactly MIN_SWAP the looser MAX_IMPACT_AT_MIN_PCT applies, because
    # there is no smaller swap to fall back to. Over that, the stock waits.
    while :; do
      quote "$WSOL" "$out_mint" "$AMOUNT" "$file.q" || { echo "slot $s $NAME: no Jupiter quote right now. It waits; the SOL stays in the vault."; return 1; }
      if [ "$AMOUNT" -gt "$min_swap" ]; then
        impact_ok "$IMPACT" "${MAX_IMPACT_PCT:-0.5}" && break
        if [ $((AMOUNT / 2)) -ge "$min_swap" ]; then AMOUNT=$((AMOUNT / 2)); else AMOUNT=$min_swap; fi
      else
        impact_ok "$IMPACT" "${MAX_IMPACT_AT_MIN_PCT:-2.0}" && break
        echo "slot $s $NAME: even the smallest swap the program takes ($AMOUNT lamports) moves the price $IMPACT. It waits; the SOL stays in the vault."
        return 1
      fi
    done
  fi
  FLOOR_MIN=$(tool min-out "$floor" "$AMOUNT")
  if [ "$OUT" -lt "$FLOOR_MIN" ]; then
    echo "slot $s $NAME: the quote ($OUT units for $AMOUNT lamports) is under the program's floor ($FLOOR_MIN). Not sent; the SOL stays in the vault and the slot waits."
    return 1
  fi
  MIN=$(max "$MIN" "$FLOOR_MIN")
  chain swap-ix "$file.q" "$VAULT" "$dest" "$file" || { echo "slot $s $NAME: Jupiter gave no swap instruction right now. It waits; the SOL stays in the vault."; return 1; }
  echo "slot $s $NAME: $AMOUNT lamports -> about $OUT units (at least $MIN; the program's floor is $FLOOR_MIN) via $ROUTE, impact $IMPACT"
}
