# SHARP v2

SHARP is a plain Solana token with a fixed supply, traded in one SHARP/SOL pool, plus a
small on-chain vault program. Trading fees from the pool's liquidity position are sent
to the vault as SOL. Anyone can then trigger the vault's swaps. Each SOL deposit is
split by shares fixed when the vault is opened:

- `burn_bps`: buys SHARP and burns it.
- `lp_bps`: buys SHARP with half and adds it, with the other half as SOL, to the same
  SHARP/SOL pool as liquidity that is locked for good.
- the rest: five tokenized-stock tokens in equal parts.

The launch settings are 3333 / 3333 / 3334 (a third each; each stock token gets about
6.67% of fees). A holder can burn SHARP to take a pro-rata share of what the vault holds.

## What it is not

- Not shares of any company and not a claim on any brokerage account.
- Not issued, endorsed or backed by the issuers of the five stock tokens.
- The vault starts empty and grows only from pool trading fees that someone collects
  and sends in. If nobody trades or nobody collects, it does not grow.
- No promise about price, value or returns.

## The five tokens the vault buys

SPCXx, HOODx, ANTx, RKLB, PLTRx (mints in `launch/amounts.env`). They are Token-2022
tokens controlled by their issuers, who can freeze, pause or seize balances (including
the vault's) and who restrict who may hold them. Their terms exclude US persons.
Redeeming pays these tokens in kind to the redeeming wallet.

## Layout

    programs/sharp_vault/     the vault program (Anchor 1.2.2) and its LiteSVM tests
    test-programs/mock_swap/  swap stand-in used only by tests
    tools/sharp_launch/       builds and signs the launch transactions, with tests
    launch/                   numbered scripts, amounts.env, token metadata json,
                              sharp_vault.so (the verified build) and verified-build.env
    test.sh                   builds everything and runs every test

## Vault program rules

- `initialize` once per SHARP mint, signed by the mint keypair. Requires a legacy SPL
  mint with no mint authority and no freeze authority. Fixes for good: the five mints,
  `burn_bps` (0 to 5000), `lp_bps` (0 to 5000, the two together at most 7000) and
  `redeem_fee_bps` (0 to 300).
- `crank(slot, amount_in, min_out, swap_data)`: anyone. One swap per call through
  Jupiter v6 only. Each slot is owed its share of incoming SOL on chain. Output must
  land in the program's own token account for that slot and clear an on-chain price
  floor. Slots 0 to 4 are the stock tokens. Slot 5 buys SHARP and burns it in the same
  instruction. Slot 6 is the liquidity slot: the SHARP it buys lands in an account
  owned by a second program address (the "lp" address) and the same amount of SOL is
  set aside next to it as wrapped SOL.
- `lp_add(liquidity)`: anyone. Adds what is waiting at the lp address to that address's
  own Meteora DAMM v2 position in the SHARP/SOL pool and permanently locks it in the
  same instruction. It refuses any other pool or position, refuses if anything in the
  position would be left unlocked, and only runs while the pool's price is near the
  slot's reference rate, so liquidity is not added at a price someone has just pushed.
  Whatever does not fit the pool's ratio stays for the next call.
- `claim_lp_fees`: anyone. Moves that position's SOL fees into the vault, where they
  are split like any other SOL that arrives.
- `redeem(amount, skip_mask)`: anyone holding SHARP. Burns it and pays the pro-rata
  share of the five stock tokens the vault holds and of its unswapped SOL, less
  `redeem_fee_bps`, which stays in the vault for the remaining holders. The last
  holder out pays no haircut.
- Not redeemable: the liquidity position owned by the lp address, and any SHARP or SOL
  waiting at the lp address between the swap and the add. No instruction pays these to
  anyone. They can only go into the pool, where they stay locked.
- The lp address never signs a swap. The address that signs swaps does not own the
  position.
- No admin, no withdraw, no pause, no fee switch, no setter of any kind.

## Upgrade authority

Until `launch/7_make_immutable.sh` is run, the wallet that deployed the program can
replace the whole program with any code, which includes code that moves the vault's
assets. It has no other power. After step 7 nobody can change the program, and a bug
in it can never be fixed. `launch/go.sh` runs step 7 as its last step, behind a typed
`MAKE IMMUTABLE` gate, once the verified-build record is on chain.

## Build and test

    ./test.sh          # needs Anchor 1.2.2, Rust 1.89.0, Solana CLI with build-sbf

51 tests: the vault program in LiteSVM with a stand-in swap program, and the launch
tool against the real Metaplex and Meteora DAMM v2 programs (pool, lock, the vault's
own position, later adds, fee claims). Jupiter itself is not part of the test suite.

## Verified build

The program that gets deployed is `launch/sharp_vault.so`. It was built inside Docker:

    solana-verify build --library-name sharp_vault --arch v3 \
        -b solanafoundation/solana-verifiable-build:4.1.2

`launch/verified-build.env` records its hash, the source commit it was built from and
the image. `launch/2_deploy.sh` deploys only that file and refuses if its hash differs
from the recorded one. A normal local build does not match the Docker build byte for
byte, so it is never deployed.

After deploy, `launch/2b_verify.sh` writes the on-chain verify record and asks the
public verifier to rebuild the commit:

    solana-verify verify-from-repo --program-id Bbjpf6sj2SofrBCTEmxMqJyTLMhqfBwJ2WGmd9fzTDX7 \
        https://github.com/jlgas2023-maker/sharp-vault --commit-hash <VERIFIED_COMMIT> \
        --library-name sharp_vault --arch v3 -b solanafoundation/solana-verifiable-build:4.1.2
    solana-verify remote submit-job --program-id Bbjpf6sj2SofrBCTEmxMqJyTLMhqfBwJ2WGmd9fzTDX7 \
        --uploader <deploy wallet>

To check it yourself: `solana-verify get-program-hash Bbjpf6sj2SofrBCTEmxMqJyTLMhqfBwJ2WGmd9fzTDX7`
must print the hash in `launch/verified-build.env`.

## Launch order

`launch/go.sh` runs: 1 token, 2 deploy, 2b verify record, 3 open the vault, 4 pool,
4b the vault's own pool position, 5 lock, 6 read-only report, 7 make immutable.
`SEED_SOL="auto"` in `launch/amounts.env` seeds the pool with what the launch wallet
holds when the vault is opened, less `KEEP_BACK_SOL` and about 0.09 SOL for rent and
fees, and refuses under 0.5 SOL. By hand afterwards: `collect_fees.sh` (the launch
wallet claims its position's fees into the vault, then anyone's claim of the vault
position's fees) and `crank.sh` (swaps and liquidity adds, any wallet).

## Security contact

Embedded in the program as security.txt. See `SECURITY.md`.
