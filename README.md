# SHARP v2

SHARP is a plain Solana token with a fixed supply, traded in one SHARP/SOL pool, plus a
small on-chain vault program. Trading fees from the pool's liquidity position are sent
to the vault as SOL. Anyone can then trigger swaps that turn that SOL into five
tokenized-stock tokens (and, if set, into SHARP that is burned). A holder can burn
SHARP to take a pro-rata share of whatever the vault holds.

## What it is not

- Not shares of any company and not a claim on any brokerage account.
- Not issued, endorsed or backed by the issuers of the five stock tokens.
- The vault starts empty and grows only from pool trading fees that someone collects
  and sends in. If nobody trades or nobody collects, it does not grow.
- No promise about price, value or returns.

## The five tokens the vault buys (20% each of the non-burn share)

SPCXx, HOODx, ANTx, RKLB, PLTRx (mints in `launch/amounts.env`). They are Token-2022
tokens controlled by their issuers, who can freeze, pause or seize balances (including
the vault's) and who restrict who may hold them. Their terms exclude US persons.
Redeeming pays these tokens in kind to the redeeming wallet.

## Layout

    programs/sharp_vault/     the vault program (Anchor 1.2.2) and its LiteSVM tests
    test-programs/mock_swap/  swap stand-in used only by tests
    tools/sharp_launch/       builds and signs the launch transactions, with tests
    launch/                   numbered scripts, amounts.env, token metadata json
    test.sh                   builds everything and runs every test

## Vault program rules

- `initialize` once per SHARP mint, signed by the mint keypair. Requires a legacy SPL
  mint with no mint authority and no freeze authority. Fixes the five mints,
  `burn_bps` (0 to 5000) and `redeem_fee_bps` (0 to 300) for good.
- `crank(slot, amount_in, min_out, swap_data)`: anyone. One swap per call through
  Jupiter v6 only. Each slot is owed its share of incoming SOL on chain. Output must
  land in the vault's own token account and clear an on-chain price floor. Slot 5 buys
  SHARP and burns it in the same instruction.
- `redeem(amount, skip_mask)`: anyone holding SHARP. Burns it and pays the pro-rata
  share of each vault asset and of unswapped SOL, less `redeem_fee_bps`, which stays in
  the vault for the remaining holders. The last holder out pays no haircut.
- No admin, no withdraw, no pause, no fee switch, no setter of any kind.

## Upgrade authority

Until `launch/7_make_immutable.sh` is run, the wallet that deployed the program can
replace the whole program with any code, which includes code that moves the vault's
assets. It has no other power. After step 7 nobody can change the program.

## Build and test

    ./test.sh          # needs Anchor 1.2.2, Rust 1.89.0, Solana CLI with build-sbf

## Verified build (not yet tried)

    solana-verify build --library-name sharp_vault          # needs Docker
    solana program deploy target/deploy/sharp_vault.so ...  # deploy THAT file
    solana-verify verify-from-repo --program-id Bbjpf6sj2SofrBCTEmxMqJyTLMhqfBwJ2WGmd9fzTDX7 \
        https://github.com/<owner>/sharp-vault --library-name sharp_vault

A normal local build will not match the Docker build byte for byte, so the verified
build has to be the one that is deployed.

## Security contact

Embedded in the program as security.txt. Report problems through the repository.
