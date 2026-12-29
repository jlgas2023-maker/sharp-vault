# Shared by every launch script. Sourced, not run.
set -euo pipefail
cd "$(dirname "$0")/.."
export PATH="$HOME/.local/share/solana/install/active_release/bin:$HOME/.cargo/bin:$PATH"
AMOUNTS="${AMOUNTS:-launch/amounts.env}"; STATE="${STATE:-launch/state.env}"
source "$AMOUNTS"
[ -f "$STATE" ] && source "$STATE"
export RPC="${RPC:-https://api.mainnet-beta.solana.com}"
export JUP_API JUP_MAX_ACCOUNTS JUP_SLIPPAGE_BPS
PAYER="${PAYER:-$HOME/.config/solana/id.json}"
SHARP_KEY="${SHARP_KEY:-launch/sharp-mint.json}"
NFT_KEY="${NFT_KEY:-launch/position-nft.json}"
LP_NFT_KEY="${LP_NFT_KEY:-launch/lp-position-nft.json}"
LP_BPS="${LP_BPS:-0}"
PROGRAM_KEY="target/deploy/sharp_vault-keypair.json"
PROGRAM_ID=Bbjpf6sj2SofrBCTEmxMqJyTLMhqfBwJ2WGmd9fzTDX7
TOKEN_PROGRAM=TokenkegQfeZyiNwAJbNbGKPFXCWuBvf9Ss623VQ5DA
WSOL=So11111111111111111111111111111111111111112
CP_AMM=cpamdpZCGKUy5JxQXB4dcpGPiikHawvSWAd6mEn1sGG
TMP="${TMPDIR:-/tmp}/sharp-launch.$$"; mkdir -p "$TMP"; trap 'rm -rf "$TMP"' EXIT

cargo build -q --offline -p sharp_launch
tool() { target/debug/sharp_launch "$@"; }
chain() { python3 launch/lib.py "$@"; }
save() { echo "$1=\"$2\"" >> "$STATE"; }
die() { echo "STOP: $*" >&2; exit 1; }
ask() { read -r -p "$1 Type yes to send: " ok; [ "$ok" = yes ] || die "not sent"; }
# need VAR "what to do": stop if a setting or an earlier step's result is missing
need() { [ -n "${!1:-}" ] || die "$1 is not set. $2"; }
payer_address() { solana address -k "$PAYER"; }
# units WHOLE DECIMALS -> base units (exact, accepts decimals like 12.5)
units() { python3 -c "from decimal import Decimal as D; import sys; v=D(sys.argv[1])*10**int(sys.argv[2]); assert v==int(v) and v>0; print(int(v))" "$1" "$2"; }
# sol LAMPORTS -> SOL as a decimal string
sol() { python3 -c "import sys; print(f'{int(sys.argv[1])/10**9:.4f}'.rstrip('0').rstrip('.'))" "$1"; }
KEEP_BACK_SOL="${KEEP_BACK_SOL:-0.15}"
# resolve_seed RESERVE_LAMPORTS: sets SEED_LAMPORTS, the SOL that goes into the pool.
# A number in SEED_SOL is used as is. SEED_SOL="auto" means: wallet balance, minus
# KEEP_BACK_SOL (for the later lock, verify record, lookup table, fee collection and
# make-immutable transactions), minus RESERVE_LAMPORTS (what the steps up to and
# including pool creation still cost), rounded down to 0.01 SOL. The first step that
# needs it fixes the number in state.env, so the vault and the pool use the same seed.
resolve_seed() {
  need SEED_SOL "Set it in launch/amounts.env: a number of SOL, or auto."
  SEED_IS_NEW=""
  if [ "$SEED_SOL" != auto ]; then SEED_LAMPORTS=$(units "$SEED_SOL" 9); return; fi
  if [ -n "${AUTO_SEED_LAMPORTS:-}" ]; then SEED_LAMPORTS="$AUTO_SEED_LAMPORTS"; return; fi
  local bal keep; bal=$(chain balance "$(payer_address)"); keep=$(units "$KEEP_BACK_SOL" 9)
  SEED_LAMPORTS=$(( (bal - keep - $1) / 10000000 * 10000000 ))
  echo "pool seed (auto): wallet holds $(sol "$bal") SOL, keeping back $KEEP_BACK_SOL SOL for later steps and $(sol "$1") SOL for rent and fees up to the pool"
  [ "$SEED_LAMPORTS" -ge 500000000 ] || die "the automatic pool seed would be $(sol "$SEED_LAMPORTS") SOL, under the 0.5 SOL minimum. Add SOL to the wallet."
  echo "pool seed (auto): $(sol "$SEED_LAMPORTS") SOL"
  SEED_IS_NEW=1
}
# field "K=V lines" K -> V
field() { echo "$1" | sed -n "s/^$2=//p"; }

echo "cluster: $RPC"
echo "wallet:  $(payer_address)"

# Reads the mint and its metadata from chain and checks every scanner-facing property.
# Stops the calling script if any check fails.
check_token() {
  local mint="$1" m md
  m=$(chain acct "$mint"); [ "$m" != MISSING ] || die "mint $mint is not on chain"
  md=$(chain acct "$(tool metadata "$mint")"); [ "$md" != MISSING ] || die "metadata account is not on chain"
  set -- $m; local mo="$1" mdata="$3"; set -- $md
  tool check-token "$mo" "$mdata" "$1" "$3" "$TOKEN_NAME" "$TOKEN_SYMBOL" "$TOKEN_URI" "$DECIMALS" "$(units "$SUPPLY" "$DECIMALS")" \
    || die "token checks failed. Do not go on to the next step."
}
# vault_info -> K=V lines for the vault (after splitting any unallocated SOL)
vault_info() {
  local vault v
  vault=$(field "$(tool addresses "$SHARP_MINT" "$LEG_MINTS" "$PROGRAMS")" VAULT)
  v=$(chain acct "$vault"); [ "$v" != MISSING ] || die "the vault is not open yet (step 3)"
  set -- $v
  tool vault "$3" "$2" "$(chain rent "$(echo "$3" | base64 -d | wc -c | tr -d ' ')")"
}
