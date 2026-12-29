#!/bin/bash
# Build the deployable program and the test-only variants, then run every LiteSVM test.
# target/deploy/sharp_vault.so      = the real program (Jupiter whitelisted)
# target/test-deploy/sharp_vault.so = same code with the mock swap program whitelisted
# target/test-deploy/mock_swap.so   = the mock swap program. Never deploy anything from test-deploy.
set -euo pipefail
cd "$(dirname "$0")"
export PATH="$HOME/.local/share/solana/install/active_release/bin:$HOME/.cargo/bin:$PATH"
# --arch v3: mainnet no longer accepts deploys of older program formats (SIMD-0500).
cargo build-sbf --manifest-path programs/sharp_vault/Cargo.toml --arch v3 --sbf-out-dir target/deploy
cargo build-sbf --manifest-path programs/sharp_vault/Cargo.toml --features test-swap --arch v3 --sbf-out-dir target/test-deploy
cargo build-sbf --manifest-path test-programs/mock_swap/Cargo.toml --sbf-out-dir target/test-deploy
# Real mainnet programs for tests only (read-only dumps): Metaplex Token Metadata and Meteora DAMM v2.
[ -f target/test-deploy/mpl_token_metadata.so ] || solana program dump -u https://api.mainnet-beta.solana.com metaqbxxUerdq28cj1RbAWkYQm3ybzjb6a8bt518x1s target/test-deploy/mpl_token_metadata.so
[ -f target/test-deploy/cp_amm.so ] || solana program dump -u https://api.mainnet-beta.solana.com cpamdpZCGKUy5JxQXB4dcpGPiikHawvSWAd6mEn1sGG target/test-deploy/cp_amm.so
cargo test --workspace "$@"
