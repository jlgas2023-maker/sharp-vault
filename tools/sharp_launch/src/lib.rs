//! Instruction builders for the SHARP v2 launch. Pure functions: no network, no keys.
//! The `sharp_launch` binary signs what these build; the shell scripts send it.

use {
    anchor_lang::{
        solana_program::{
            instruction::{AccountMeta, Instruction},
            pubkey::Pubkey,
        },
        pubkey, InstructionData, ToAccountMetas,
    },
    num_bigint::BigUint,
    spl_associated_token_account_interface::{
        address::get_associated_token_address_with_program_id,
        instruction::create_associated_token_account_idempotent,
    },
};

pub const TOK: Pubkey = pubkey!("TokenkegQfeZyiNwAJbNbGKPFXCWuBvf9Ss623VQ5DA");
pub const T22: Pubkey = pubkey!("TokenzQdBNbLqP5VEhdkAS6EPFLC1PHnBqCXEpPxuEb");
pub const SYSTEM: Pubkey = pubkey!("11111111111111111111111111111111");
pub const WSOL: Pubkey = pubkey!("So11111111111111111111111111111111111111112");
pub const METAPLEX: Pubkey = pubkey!("metaqbxxUerdq28cj1RbAWkYQm3ybzjb6a8bt518x1s");
pub const CP_AMM: Pubkey = pubkey!("cpamdpZCGKUy5JxQXB4dcpGPiikHawvSWAd6mEn1sGG");
pub const CP_AMM_AUTHORITY: Pubkey = pubkey!("HLnpSz9h2S4hiLQ43rnSD9XkcUThA7B8hQMKmDaiTLcC");
pub const ALT_PROGRAM: Pubkey = pubkey!("AddressLookupTab1e1111111111111111111111111");
pub const COMPUTE_BUDGET: Pubkey = pubkey!("ComputeBudget111111111111111111111111111111");

pub const MIN_SQRT_PRICE: u128 = 4_295_048_016;
pub const MAX_SQRT_PRICE: u128 = 79_226_673_521_066_979_257_578_248_091;
pub const MINT_LEN: usize = 82;

pub fn ata(wallet: &Pubkey, mint: &Pubkey, program: &Pubkey) -> Pubkey {
    get_associated_token_address_with_program_id(wallet, mint, program)
}
pub fn lp_pda(sharp: &Pubkey) -> Pubkey {
    Pubkey::find_program_address(&[sharp_vault::LP_SEED, sharp.as_ref()], &sharp_vault::id()).0
}
pub fn fee_pda(sharp: &Pubkey) -> Pubkey {
    Pubkey::find_program_address(&[sharp_vault::FEE_SEED, sharp.as_ref()], &sharp_vault::id()).0
}
pub fn vault_pda(sharp: &Pubkey) -> Pubkey {
    Pubkey::find_program_address(&[sharp_vault::VAULT_SEED, sharp.as_ref()], &sharp_vault::id()).0
}
pub fn metadata_pda(mint: &Pubkey) -> Pubkey {
    Pubkey::find_program_address(&[b"metadata", METAPLEX.as_ref(), mint.as_ref()], &METAPLEX).0
}
pub fn compute_limit(units: u32) -> Instruction {
    Instruction::new_with_bytes(COMPUTE_BUDGET, &[&[2u8][..], &units.to_le_bytes()].concat(), vec![])
}
pub fn compute_price(micro_lamports: u64) -> Instruction {
    Instruction::new_with_bytes(COMPUTE_BUDGET, &[&[3u8][..], &micro_lamports.to_le_bytes()].concat(), vec![])
}

fn borsh_str(out: &mut Vec<u8>, s: &str) {
    out.extend_from_slice(&(s.len() as u32).to_le_bytes());
    out.extend_from_slice(s.as_bytes());
}

// ------------------------------------------------------------------ 1. token

/// One transaction that creates SHARP and finishes it: plain SPL mint with no freeze
/// authority, immutable metadata, the whole supply minted to the payer, then the mint
/// authority removed. There is never a moment on chain where more could be minted.
#[allow(clippy::too_many_arguments)]
pub fn token_ixs(
    payer: &Pubkey,
    mint: &Pubkey,
    name: &str,
    symbol: &str,
    uri: &str,
    decimals: u8,
    supply_raw: u64,
    mint_rent: u64,
) -> Vec<Instruction> {
    let acct = ata(payer, mint, &TOK);
    let mut md = vec![33u8]; // CreateMetadataAccountV3
    borsh_str(&mut md, name);
    borsh_str(&mut md, symbol);
    borsh_str(&mut md, uri);
    md.extend_from_slice(&0u16.to_le_bytes()); // seller fee
    md.extend_from_slice(&[0, 0, 0]); // no creators, collection, uses
    md.push(0); // is_mutable = false
    md.push(0); // no collection details
    vec![
        solana_system_interface::instruction::create_account(payer, mint, mint_rent, MINT_LEN as u64, &TOK),
        spl_token_interface::instruction::initialize_mint2(&TOK, mint, payer, None, decimals).unwrap(),
        create_associated_token_account_idempotent(payer, payer, mint, &TOK),
        spl_token_interface::instruction::mint_to(&TOK, mint, &acct, payer, &[], supply_raw).unwrap(),
        Instruction::new_with_bytes(
            METAPLEX,
            &md,
            vec![
                AccountMeta::new(metadata_pda(mint), false),
                AccountMeta::new_readonly(*mint, false),
                AccountMeta::new_readonly(*payer, true),
                AccountMeta::new(*payer, true),
                AccountMeta::new_readonly(*payer, false),
                AccountMeta::new_readonly(SYSTEM, false),
            ],
        ),
        spl_token_interface::instruction::set_authority(
            &TOK,
            mint,
            None,
            spl_token_interface::instruction::AuthorityType::MintTokens,
            payer,
            &[],
        )
        .unwrap(),
    ]
}

/// What a scanner checks on the mint account. Returns the list of problems (empty = clean).
pub fn check_mint(owner: &Pubkey, data: &[u8], want_supply: u64, want_decimals: u8) -> Vec<String> {
    let mut bad = vec![];
    if *owner != TOK {
        bad.push("mint is not owned by the plain SPL Token program".into());
    }
    if data.len() != MINT_LEN {
        bad.push(format!("mint account is {} bytes, a plain mint is {MINT_LEN} (extensions present?)", data.len()));
        return bad;
    }
    if data[0..4] != [0, 0, 0, 0] {
        bad.push("mint authority is still set".into());
    }
    let supply = u64::from_le_bytes(data[36..44].try_into().unwrap());
    if supply != want_supply {
        bad.push(format!("supply is {supply}, expected {want_supply}"));
    }
    if data[44] != want_decimals {
        bad.push(format!("decimals is {}, expected {want_decimals}", data[44]));
    }
    if data[45] != 1 {
        bad.push("mint is not initialized".into());
    }
    if data[46..50] != [0, 0, 0, 0] {
        bad.push("freeze authority is set".into());
    }
    bad
}

/// Reads the Metaplex metadata account. Returns (name, symbol, uri, is_mutable).
pub fn parse_metadata(data: &[u8]) -> Option<(String, String, String, bool)> {
    let mut o = 1 + 32 + 32;
    let mut s = || -> Option<String> {
        let n = u32::from_le_bytes(data.get(o..o + 4)?.try_into().ok()?) as usize;
        let v = data.get(o + 4..o + 4 + n)?;
        o += 4 + n;
        Some(String::from_utf8_lossy(v).trim_end_matches('\0').to_string())
    };
    let (name, symbol, uri) = (s()?, s()?, s()?);
    o += 2; // seller fee
    if *data.get(o)? == 1 {
        let n = u32::from_le_bytes(data.get(o + 1..o + 5)?.try_into().ok()?) as usize;
        o += 5 + n * 34;
    } else {
        o += 1;
    }
    o += 1; // primary sale happened
    Some((name, symbol, uri, *data.get(o)? != 0))
}

pub fn check_metadata(data: &[u8], name: &str, symbol: &str, uri: &str) -> Vec<String> {
    let mut bad = vec![];
    match parse_metadata(data) {
        None => bad.push("metadata account could not be read".into()),
        Some((n, s, u, mutable)) => {
            if mutable {
                bad.push("metadata is still mutable".into());
            }
            if n != name || s != symbol || u != uri {
                bad.push(format!("metadata reads {n} / {s} / {u}, expected {name} / {symbol} / {uri}"));
            }
        }
    }
    bad
}

// ------------------------------------------------------------------ 2. vault

/// Opens the vault (needs the SHARP mint keypair's signature) and creates its token
/// accounts: the five legs, wrapped SOL, and SHARP (for the buy and burn), plus the
/// lp address's SHARP and wrapped SOL accounts (for the liquidity slot).
pub fn init_ixs(
    payer: &Pubkey,
    sharp: &Pubkey,
    mints: &[Pubkey; 5],
    programs: &[Pubkey; 5],
    rates: [u128; 5],
    burn_bps: u16,
    lp_bps: u16,
    redeem_fee_bps: u16,
) -> Vec<Instruction> {
    let vault = vault_pda(sharp);
    let mut metas = sharp_vault::accounts::Initialize {
        payer: *payer,
        vault,
        sharp_mint: *sharp,
        system_program: SYSTEM,
    }
    .to_account_metas(None);
    metas.extend(mints.iter().map(|m| AccountMeta::new_readonly(*m, false)));
    let mut ixs = vec![Instruction::new_with_bytes(
        sharp_vault::id(),
        &sharp_vault::instruction::Initialize { ref_rates: rates, burn_bps, lp_bps, redeem_fee_bps }.data(),
        metas,
    )];
    for i in 0..5 {
        ixs.push(create_associated_token_account_idempotent(payer, &vault, &mints[i], &programs[i]));
    }
    ixs.push(create_associated_token_account_idempotent(payer, &vault, &WSOL, &TOK));
    ixs.push(create_associated_token_account_idempotent(payer, &vault, sharp, &TOK));
    ixs
}

/// The lp address's two token accounts. A second transaction at step 3 (the first is full).
pub fn lp_account_ixs(payer: &Pubkey, sharp: &Pubkey) -> Vec<Instruction> {
    let lp = lp_pda(sharp);
    vec![
        create_associated_token_account_idempotent(payer, &lp, sharp, &TOK),
        create_associated_token_account_idempotent(payer, &lp, &WSOL, &TOK),
    ]
}

/// Burn SHARP for a pro-rata share of the vault, paid in kind to the holder's own
/// token accounts (created here if missing). Anyone holding SHARP can send this.
pub fn redeem_ixs(user: &Pubkey, sharp: &Pubkey, mints: &[Pubkey; 5], programs: &[Pubkey; 5], amount: u64, skip_mask: u8) -> Vec<Instruction> {
    let vault = vault_pda(sharp);
    let mut ixs = vec![];
    let mut metas = sharp_vault::accounts::Redeem {
        user: *user,
        vault,
        sharp_mint: *sharp,
        user_sharp: ata(user, sharp, &TOK),
        sharp_token_program: TOK,
    }
    .to_account_metas(None);
    for i in 0..5 {
        if skip_mask & (1 << i) == 0 {
            ixs.push(create_associated_token_account_idempotent(user, user, &mints[i], &programs[i]));
        }
        metas.push(AccountMeta::new_readonly(mints[i], false));
        metas.push(AccountMeta::new(ata(user, &mints[i], &programs[i]), false));
        metas.push(AccountMeta::new(ata(&vault, &mints[i], &programs[i]), false));
    }
    metas.push(AccountMeta::new_readonly(T22, false));
    ixs.push(Instruction::new_with_bytes(sharp_vault::id(), &sharp_vault::instruction::Redeem { amount, skip_mask }.data(), metas));
    ixs
}

/// Every address a crank touches that is the same on every crank. Goes into the
/// vault's address lookup table so crank transactions stay under the size limit.
pub fn vault_addresses(sharp: &Pubkey, mints: &[Pubkey; 5], programs: &[Pubkey; 5]) -> Vec<Pubkey> {
    let vault = vault_pda(sharp);
    let lp = lp_pda(sharp);
    let mut v = vec![vault, ata(&vault, &WSOL, &TOK), TOK, T22, SYSTEM, sharp_vault::SWAP_PROGRAM_ID, WSOL, *sharp, ata(&vault, sharp, &TOK)];
    v.push(ata(&lp, sharp, &TOK));
    v.push(ata(&lp, &WSOL, &TOK));
    v.push(pool_keys(sharp, &Pubkey::default()).pool);
    for i in 0..5 {
        v.push(ata(&vault, &mints[i], &programs[i]));
        v.push(mints[i]);
    }
    v.push(sharp_vault::id());
    // What a fee claim names, so a claim and cranks fit in one transaction.
    let k = pool_keys(sharp, &Pubkey::default());
    v.extend_from_slice(&[lp, fee_pda(sharp), k.vault_a, k.vault_b, k.event_authority, CP_AMM, CP_AMM_AUTHORITY]);
    v
}

/// One versioned transaction from `ixs` with the given lookup tables. Returns the
/// message, its size on the wire with `signers` signatures, and how many accounts it
/// locks. `Err` if it is over the network's limits (1232 bytes, 64 accounts).
pub fn compile_v0(
    payer: &Pubkey,
    ixs: &[Instruction],
    lookups: &[solana_message::AddressLookupTableAccount],
    blockhash: solana_hash::Hash,
    signers: usize,
) -> Result<(solana_message::v0::Message, usize, usize), String> {
    let msg = solana_message::v0::Message::try_compile(payer, ixs, lookups, blockhash).map_err(|e| format!("cannot build the transaction: {e}"))?;
    let locks = msg.account_keys.len() + msg.address_table_lookups.iter().map(|l| l.writable_indexes.len() + l.readonly_indexes.len()).sum::<usize>();
    let bytes = 1 + 64 * signers + bincode::serialize(&solana_message::VersionedMessage::V0(msg.clone())).map_err(|e| e.to_string())?.len();
    if locks > MAX_TX_ACCOUNTS {
        return Err(format!("{locks} accounts, the limit is {MAX_TX_ACCOUNTS}"));
    }
    if bytes > MAX_TX_BYTES {
        return Err(format!("{bytes} bytes, the limit is {MAX_TX_BYTES}"));
    }
    Ok((msg, bytes, locks))
}
pub const MAX_TX_BYTES: usize = 1232;
pub const MAX_TX_ACCOUNTS: usize = 64;

/// Addresses stored in a lookup table account (56-byte header, then 32 bytes each).
pub fn parse_alt(data: &[u8]) -> Vec<Pubkey> {
    data.get(56..)
        .unwrap_or(&[])
        .chunks_exact(32)
        .map(|c| Pubkey::new_from_array(c.try_into().unwrap()))
        .collect()
}

// ------------------------------------------------------------------- 3. pool

pub struct PoolKeys {
    pub pool: Pubkey,
    pub position: Pubkey,
    pub nft_account: Pubkey,
    pub vault_a: Pubkey,
    pub vault_b: Pubkey,
    pub event_authority: Pubkey,
}

/// SHARP is token A, wrapped SOL is token B (fees are collected in token B only).
pub fn pool_keys(sharp: &Pubkey, nft_mint: &Pubkey) -> PoolKeys {
    let (hi, lo) = if sharp.to_bytes() > WSOL.to_bytes() { (sharp, &WSOL) } else { (&WSOL, sharp) };
    let pool = Pubkey::find_program_address(&[b"cpool", hi.as_ref(), lo.as_ref()], &CP_AMM).0;
    PoolKeys {
        pool,
        position: Pubkey::find_program_address(&[b"position", nft_mint.as_ref()], &CP_AMM).0,
        nft_account: Pubkey::find_program_address(&[b"position_nft_account", nft_mint.as_ref()], &CP_AMM).0,
        vault_a: Pubkey::find_program_address(&[b"token_vault", sharp.as_ref(), pool.as_ref()], &CP_AMM).0,
        vault_b: Pubkey::find_program_address(&[b"token_vault", WSOL.as_ref(), pool.as_ref()], &CP_AMM).0,
        event_authority: Pubkey::find_program_address(&[b"__event_authority"], &CP_AMM).0,
    }
}

/// Starting sqrt price (Q64.64) and liquidity for a full-range pool seeded with
/// `sharp_raw` SHARP base units and `lamports`.
pub fn pool_math(sharp_raw: u64, lamports: u64) -> (u128, u128) {
    let one = BigUint::from(1u8);
    let sqrt_price_big = ((BigUint::from(lamports) << 128usize) / BigUint::from(sharp_raw)).sqrt();
    let sqrt_price: u128 = sqrt_price_big.clone().try_into().expect("price out of range");
    assert!(sqrt_price > MIN_SQRT_PRICE && sqrt_price < MAX_SQRT_PRICE, "price out of range");
    let (min, max) = (BigUint::from(MIN_SQRT_PRICE), BigUint::from(MAX_SQRT_PRICE));
    let la = BigUint::from(sharp_raw) * &sqrt_price_big * &max / (&max - &sqrt_price_big);
    let lb = (BigUint::from(lamports) << 128usize) / (&sqrt_price_big - &min);
    let l = la.min(lb) - one; // one unit under, so rounding never asks for more than was set
    (sqrt_price, l.try_into().expect("liquidity out of range"))
}

/// Highest opening fee the tool will build (5%).
pub const MAX_OPEN_FEE_BPS: u16 = 500;
pub const MIN_POOL_FEE_BPS: u16 = 10;
pub const MIN_OPEN_DECAY_SECS: u64 = 60;
pub const MAX_OPEN_DECAY_SECS: u64 = 86_400;

/// The pool's fee schedule: (cliff fee numerator of 1e9, number of periods, seconds
/// per period, reduction per period). The fee starts at `open_fee_bps` and steps down
/// one basis point at a time until it reaches `fee_bps`, where it stays. With
/// `open_fee_bps == fee_bps` (or `decay_secs == 0`) the fee is flat from the start.
pub fn fee_schedule(fee_bps: u16, open_fee_bps: u16, decay_secs: u64) -> Result<(u64, u16, u64, u64), String> {
    if !(MIN_POOL_FEE_BPS..=MAX_OPEN_FEE_BPS).contains(&fee_bps) {
        return Err(format!("POOL_FEE_BPS must be {MIN_POOL_FEE_BPS} to {MAX_OPEN_FEE_BPS}"));
    }
    if open_fee_bps > MAX_OPEN_FEE_BPS {
        return Err(format!("OPEN_FEE_BPS must be at most {MAX_OPEN_FEE_BPS} (5%)"));
    }
    if open_fee_bps < fee_bps {
        return Err("OPEN_FEE_BPS must not be below POOL_FEE_BPS".into());
    }
    let steps = (open_fee_bps - fee_bps) as u64;
    if steps == 0 || decay_secs == 0 {
        return Ok((fee_bps as u64 * 100_000, 0, 0, 0));
    }
    if !(MIN_OPEN_DECAY_SECS..=MAX_OPEN_DECAY_SECS).contains(&decay_secs) || decay_secs < steps {
        return Err(format!("OPEN_FEE_DECAY_SECONDS must be {MIN_OPEN_DECAY_SECS} to {MAX_OPEN_DECAY_SECS} and at least one second per basis point"));
    }
    Ok((open_fee_bps as u64 * 100_000, steps as u16, decay_secs / steps, 100_000))
}

/// Create the SHARP/SOL pool on Meteora DAMM v2 and seed it, in one transaction.
/// Full range, fees collected in SOL only, trading open at once. The fee starts at
/// `open_fee_bps` and steps down to `fee_bps` over about `decay_secs` (see
/// `fee_schedule`). The position NFT goes to the payer; `lock_and_hand_ixs` (same
/// transaction at launch) locks the position and hands the NFT to the vault's lp address.
#[allow(clippy::too_many_arguments)]
pub fn pool_ixs(
    payer: &Pubkey,
    sharp: &Pubkey,
    nft_mint: &Pubkey,
    sharp_raw: u64,
    lamports: u64,
    fee_bps: u16,
    open_fee_bps: u16,
    decay_secs: u64,
) -> Result<(Vec<Instruction>, u128), String> {
    let k = pool_keys(sharp, nft_mint);
    let (sqrt_price, liquidity) = pool_math(sharp_raw, lamports);
    let wsol = ata(payer, &WSOL, &TOK);
    let (cliff, periods, period_secs, reduction) = fee_schedule(fee_bps, open_fee_bps, decay_secs)?;
    let mut d = vec![20, 161, 241, 24, 189, 221, 180, 2];
    // pool_fees.base_fee: time schedule, linear (mode 0).
    d.extend_from_slice(&cliff.to_le_bytes()); // of 1e9
    d.extend_from_slice(&periods.to_le_bytes());
    d.extend_from_slice(&period_secs.to_le_bytes());
    d.extend_from_slice(&reduction.to_le_bytes());
    d.push(0);
    d.extend_from_slice(&0u16.to_le_bytes()); // compounding_fee_bps
    d.push(0); // padding
    d.push(0); // no dynamic fee
    d.extend_from_slice(&MIN_SQRT_PRICE.to_le_bytes());
    d.extend_from_slice(&MAX_SQRT_PRICE.to_le_bytes());
    d.push(0); // no alpha vault
    d.extend_from_slice(&liquidity.to_le_bytes());
    d.extend_from_slice(&sqrt_price.to_le_bytes());
    d.push(1); // activation type: timestamp, so the schedule's periods are seconds
    d.push(1); // collect fee mode: OnlyB (SOL)
    d.push(0); // activate now
    let init = Instruction::new_with_bytes(
        CP_AMM,
        &d,
        vec![
            AccountMeta::new_readonly(*payer, false),
            AccountMeta::new(*nft_mint, true),
            AccountMeta::new(k.nft_account, false),
            AccountMeta::new(*payer, true),
            AccountMeta::new_readonly(CP_AMM_AUTHORITY, false),
            AccountMeta::new(k.pool, false),
            AccountMeta::new(k.position, false),
            AccountMeta::new_readonly(*sharp, false),
            AccountMeta::new_readonly(WSOL, false),
            AccountMeta::new(k.vault_a, false),
            AccountMeta::new(k.vault_b, false),
            AccountMeta::new(ata(payer, sharp, &TOK), false),
            AccountMeta::new(wsol, false),
            AccountMeta::new_readonly(TOK, false),
            AccountMeta::new_readonly(TOK, false),
            AccountMeta::new_readonly(T22, false),
            AccountMeta::new_readonly(SYSTEM, false),
            AccountMeta::new_readonly(k.event_authority, false),
            AccountMeta::new_readonly(CP_AMM, false),
        ],
    );
    let ixs = vec![
        create_associated_token_account_idempotent(payer, payer, &WSOL, &TOK),
        solana_system_interface::instruction::transfer(payer, &wsol, lamports),
        spl_token_interface::instruction::sync_native(&TOK, &wsol).unwrap(),
        init,
        // Unwrap whatever was not needed (rounding dust) back to the payer. If the
        // payer already had wrapped SOL, that is unwrapped to the payer as well.
        spl_token_interface::instruction::close_account(&TOK, &wsol, payer, payer, &[]).unwrap(),
    ];
    Ok((ixs, liquidity))
}

/// The launch transaction: create and seed the pool, lock the position for good and
/// hand its NFT to the vault's lp address, all or nothing.
#[allow(clippy::too_many_arguments)]
pub fn launch_pool_ixs(
    payer: &Pubkey,
    sharp: &Pubkey,
    nft_mint: &Pubkey,
    sharp_raw: u64,
    lamports: u64,
    fee_bps: u16,
    open_fee_bps: u16,
    decay_secs: u64,
) -> Result<(Vec<Instruction>, u128), String> {
    let (mut ixs, liquidity) = pool_ixs(payer, sharp, nft_mint, sharp_raw, lamports, fee_bps, open_fee_bps, decay_secs)?;
    let close = ixs.pop().unwrap();
    ixs.extend(lock_and_hand_ixs(payer, sharp, nft_mint, liquidity));
    ixs.push(close);
    Ok((ixs, liquidity))
}

/// Where the launch position's NFT lives after the hand-over: a Token-2022 account
/// owned by the vault's lp address.
pub fn handed_nft_account(sharp: &Pubkey, nft_mint: &Pubkey) -> Pubkey {
    ata(&lp_pda(sharp), nft_mint, &T22)
}

/// Lock the launch position for good and hand its NFT to the vault's lp address, so
/// that no wallet key is needed to collect its fees afterwards (`claim_lp_fees` does it
/// for anyone). Goes in the same transaction as the pool creation.
pub fn lock_and_hand_ixs(payer: &Pubkey, sharp: &Pubkey, nft_mint: &Pubkey, liquidity: u128) -> Vec<Instruction> {
    let k = pool_keys(sharp, nft_mint);
    let lp = lp_pda(sharp);
    let to = handed_nft_account(sharp, nft_mint);
    let mut d = vec![12u8]; // TransferChecked
    d.extend_from_slice(&1u64.to_le_bytes());
    d.push(0);
    vec![
        lock_ix(payer, sharp, nft_mint, liquidity),
        create_associated_token_account_idempotent(payer, &lp, nft_mint, &T22),
        Instruction::new_with_bytes(
            T22,
            &d,
            vec![
                AccountMeta::new(k.nft_account, false),
                AccountMeta::new_readonly(*nft_mint, false),
                AccountMeta::new(to, false),
                AccountMeta::new_readonly(*payer, true),
            ],
        ),
    ]
}

/// What the scripts read from the pool account.
pub struct PoolInfo {
    pub cliff_fee_numerator: u64,
    pub periods: u16,
    pub period_secs: u64,
    pub reduction: u64,
    pub protocol_fee_percent: u8,
    pub liquidity: u128,
    pub sqrt_price: u128,
    pub activation_point: u64,
    pub activation_type: u8,
    pub status: u8,
    pub collect_fee_mode: u8,
    pub locked_liquidity: u128,
    pub creator: Pubkey,
}

pub fn parse_pool(data: &[u8]) -> Option<PoolInfo> {
    if data.len() < 680 {
        return None;
    }
    let u64_at = |o: usize| u64::from_le_bytes(data[o..o + 8].try_into().unwrap());
    let u128_at = |o: usize| u128::from_le_bytes(data[o..o + 16].try_into().unwrap());
    Some(PoolInfo {
        cliff_fee_numerator: u64_at(8),
        periods: u16::from_le_bytes(data[22..24].try_into().unwrap()),
        period_secs: u64_at(24),
        reduction: u64_at(32),
        protocol_fee_percent: data[48],
        liquidity: u128_at(sharp_vault::POOL_LIQUIDITY_OFFSET),
        sqrt_price: u128_at(POOL_SQRT_PRICE_OFFSET),
        activation_point: u64_at(472),
        activation_type: data[480],
        status: data[481],
        collect_fee_mode: data[484],
        locked_liquidity: u128_at(552),
        creator: Pubkey::new_from_array(data[648..680].try_into().unwrap()),
    })
}

impl PoolInfo {
    /// The base fee right now, as a numerator of 1e9 (the same sum the pool program does).
    pub fn fee_numerator_at(&self, now: u64) -> u64 {
        if self.period_secs == 0 {
            return self.cliff_fee_numerator;
        }
        let passed = (now.saturating_sub(self.activation_point) / self.period_secs).min(self.periods as u64);
        self.cliff_fee_numerator.saturating_sub(passed * self.reduction)
    }
    /// The fee once the schedule has run out.
    pub fn final_fee_numerator(&self) -> u64 {
        self.cliff_fee_numerator.saturating_sub(self.periods as u64 * self.reduction)
    }
    /// Lamports in the pool at its current price.
    pub fn sol_depth(&self) -> u128 {
        sharp_vault::mul_shr128(self.liquidity, self.sqrt_price)
    }
    /// Largest burn or liquidity slot crank the vault accepts right now.
    pub fn crank_cap(&self) -> u64 {
        (self.sol_depth() * sharp_vault::POOL_CRANK_CAP_BPS / 10_000).min(u64::MAX as u128) as u64
    }
    /// SHARP base units per lamport (times RATE_SCALE) at the pool price, and the
    /// lowest rate the vault accepts for a burn or liquidity slot crank at that price.
    pub fn rate_and_floor(&self) -> Option<(u128, u128)> {
        let r = sharp_vault::pool_rate(self.sqrt_price).ok()?;
        Some((r, sharp_vault::scale(r, 10_000 - sharp_vault::POOL_TOLERANCE_BPS)))
    }
    /// Largest `lp_add` the vault accepts right now.
    pub fn lp_add_cap(&self) -> u128 {
        self.liquidity / 10_000 * sharp_vault::LP_ADD_CAP_BPS
    }
}

/// The pool a position account belongs to.
pub fn position_pool(data: &[u8]) -> Option<Pubkey> {
    Some(Pubkey::new_from_array(data.get(8..40)?.try_into().ok()?))
}

/// Lowest rate a stock leg crank may pay at time `now`.
pub fn leg_floor(v: &sharp_vault::Vault, leg: usize, now: i64) -> u128 {
    sharp_vault::floor_of(sharp_vault::decayed_rate(v.ref_rate[leg], v.ref_time[leg], now))
}

/// Smallest whole output that meets `rate` for `amount_in` lamports.
pub fn min_out_at(rate: u128, amount_in: u64) -> u64 {
    let n = rate * amount_in as u128;
    n.div_ceil(sharp_vault::RATE_SCALE).min(u64::MAX as u128) as u64
}

/// (fee_b_pending, unlocked, vested, permanently locked) from a position account.
pub fn parse_position(data: &[u8]) -> Option<(u64, u128, u128, u128)> {
    let u = |o: usize| Some(u128::from_le_bytes(data.get(o..o + 16)?.try_into().ok()?));
    Some((u64::from_le_bytes(data.get(144..152)?.try_into().ok()?), u(152)?, u(168)?, u(184)?))
}

/// Lock the position's liquidity for good. Fees stay claimable by the NFT holder.
pub fn lock_ix(payer: &Pubkey, sharp: &Pubkey, nft_mint: &Pubkey, liquidity: u128) -> Instruction {
    let k = pool_keys(sharp, nft_mint);
    let mut d = vec![165, 176, 125, 6, 231, 171, 186, 213];
    d.extend_from_slice(&liquidity.to_le_bytes());
    Instruction::new_with_bytes(
        CP_AMM,
        &d,
        vec![
            AccountMeta::new(k.pool, false),
            AccountMeta::new(k.position, false),
            AccountMeta::new_readonly(k.nft_account, false),
            AccountMeta::new_readonly(*payer, true),
            AccountMeta::new_readonly(k.event_authority, false),
            AccountMeta::new_readonly(CP_AMM, false),
        ],
    )
}

// ------------------------------------------------------- 3b. liquidity slot

/// An empty position in the SHARP/SOL pool owned by the vault's lp address. Anyone can
/// send this (the payer covers the rent); the owner does not sign.
pub fn lp_position_ix(payer: &Pubkey, sharp: &Pubkey, nft_mint: &Pubkey) -> Instruction {
    let k = pool_keys(sharp, nft_mint);
    Instruction::new_with_bytes(
        CP_AMM,
        &[48, 215, 197, 153, 96, 203, 180, 133],
        vec![
            AccountMeta::new_readonly(lp_pda(sharp), false),
            AccountMeta::new(*nft_mint, true),
            AccountMeta::new(k.nft_account, false),
            AccountMeta::new(k.pool, false),
            AccountMeta::new(k.position, false),
            AccountMeta::new_readonly(CP_AMM_AUTHORITY, false),
            AccountMeta::new(*payer, true),
            AccountMeta::new_readonly(T22, false),
            AccountMeta::new_readonly(SYSTEM, false),
            AccountMeta::new_readonly(k.event_authority, false),
            AccountMeta::new_readonly(CP_AMM, false),
        ],
    )
}

/// Current sqrt price (Q64.64) from the pool account.
pub fn parse_pool_sqrt_price(data: &[u8]) -> Option<u128> {
    Some(u128::from_le_bytes(data.get(POOL_SQRT_PRICE_OFFSET..POOL_SQRT_PRICE_OFFSET + 16)?.try_into().ok()?))
}
/// 8 (discriminator) + 160 (pool fees) + 6 * 32 (mints, vaults, whitelisted vault,
/// padding) + 16 + 16 (liquidity, padding) + 4 * 8 + 16 + 16 (min and max sqrt price).
pub const POOL_SQRT_PRICE_OFFSET: usize = sharp_vault::POOL_SQRT_PRICE_OFFSET;

/// The most liquidity that `sharp_raw` SHARP and `lamports` can pay for at the pool's
/// current price (full range), a little under so rounding never asks for more.
pub fn liquidity_for(sqrt_price: u128, sharp_raw: u64, lamports: u64) -> u128 {
    let p = BigUint::from(sqrt_price);
    let (min, max) = (BigUint::from(MIN_SQRT_PRICE), BigUint::from(MAX_SQRT_PRICE));
    let la = BigUint::from(sharp_raw) * &p * &max / (&max - &p);
    let lb = (BigUint::from(lamports) << 128usize) / (&p - &min);
    let l = la.min(lb);
    let l = &l - &l / BigUint::from(1_000_000u32); // one part in a million under
    l.try_into().unwrap_or(0)
}

/// The vault's `lp_add`: add `liquidity` to the lp address's position and lock it.
pub fn lp_add_ix(caller: &Pubkey, sharp: &Pubkey, nft_mint: &Pubkey, liquidity: u128) -> Instruction {
    let k = pool_keys(sharp, nft_mint);
    let lp = lp_pda(sharp);
    Instruction::new_with_bytes(
        sharp_vault::id(),
        &sharp_vault::instruction::LpAdd { liquidity_delta: liquidity }.data(),
        sharp_vault::accounts::LpAdd {
            caller: *caller,
            vault: vault_pda(sharp),
            lp,
            pool: k.pool,
            position: k.position,
            position_nft_account: k.nft_account,
            lp_sharp: ata(&lp, sharp, &TOK),
            lp_wsol: ata(&lp, &WSOL, &TOK),
            token_a_vault: k.vault_a,
            token_b_vault: k.vault_b,
            sharp_mint: *sharp,
            wsol_mint: WSOL,
            token_program: TOK,
            event_authority: k.event_authority,
            cp_amm_program: CP_AMM,
        }
        .to_account_metas(None),
    )
}

/// The vault's `claim_lp_fees`: the lp position's fees go into the vault as SOL.
pub fn claim_lp_fees_ix(caller: &Pubkey, sharp: &Pubkey, nft_mint: &Pubkey) -> Instruction {
    let nft_account = pool_keys(sharp, nft_mint).nft_account;
    claim_fees_with(caller, sharp, nft_mint, nft_account)
}

/// The same for the launch position, whose NFT was handed to the lp address at launch.
pub fn claim_launch_fees_ix(caller: &Pubkey, sharp: &Pubkey, nft_mint: &Pubkey) -> Instruction {
    claim_fees_with(caller, sharp, nft_mint, handed_nft_account(sharp, nft_mint))
}

fn claim_fees_with(caller: &Pubkey, sharp: &Pubkey, nft_mint: &Pubkey, nft_account: Pubkey) -> Instruction {
    let k = pool_keys(sharp, nft_mint);
    let lp = lp_pda(sharp);
    Instruction::new_with_bytes(
        sharp_vault::id(),
        &sharp_vault::instruction::ClaimLpFees {}.data(),
        sharp_vault::accounts::ClaimLpFees {
            caller: *caller,
            vault: vault_pda(sharp),
            lp,
            fee_account: fee_pda(sharp),
            pool: k.pool,
            position: k.position,
            position_nft_account: nft_account,
            lp_sharp: ata(&lp, sharp, &TOK),
            token_a_vault: k.vault_a,
            token_b_vault: k.vault_b,
            sharp_mint: *sharp,
            wsol_mint: WSOL,
            pool_authority: CP_AMM_AUTHORITY,
            token_program: TOK,
            system_program: SYSTEM,
            event_authority: k.event_authority,
            cp_amm_program: CP_AMM,
        }
        .to_account_metas(None),
    )
}

// ---------------------------------------------------------------- 4. collect

/// Not used at launch any more (the launch position's NFT is handed to the lp address
/// and `claim_launch_fees_ix` collects for anyone). Kept for a position whose NFT still
/// sits with a wallet: claim its fees (all in SOL) and send them straight to the vault.
/// The fees land in the payer's wrapped SOL account, which is then closed with the
/// vault as the destination, so the SOL never rests in the payer's wallet. The payer's
/// wrapped SOL account must not exist beforehand (the script checks).
pub fn collect_ixs(payer: &Pubkey, sharp: &Pubkey, nft_mint: &Pubkey) -> Vec<Instruction> {
    let k = pool_keys(sharp, nft_mint);
    let wsol = ata(payer, &WSOL, &TOK);
    let claim = Instruction::new_with_bytes(
        CP_AMM,
        &[180, 38, 154, 17, 133, 33, 162, 211],
        vec![
            AccountMeta::new_readonly(CP_AMM_AUTHORITY, false),
            AccountMeta::new_readonly(k.pool, false),
            AccountMeta::new(k.position, false),
            AccountMeta::new(ata(payer, sharp, &TOK), false),
            AccountMeta::new(wsol, false),
            AccountMeta::new(k.vault_a, false),
            AccountMeta::new(k.vault_b, false),
            AccountMeta::new_readonly(*sharp, false),
            AccountMeta::new_readonly(WSOL, false),
            AccountMeta::new_readonly(k.nft_account, false),
            AccountMeta::new_readonly(*payer, true),
            AccountMeta::new_readonly(TOK, false),
            AccountMeta::new_readonly(TOK, false),
            AccountMeta::new_readonly(k.event_authority, false),
            AccountMeta::new_readonly(CP_AMM, false),
        ],
    );
    vec![
        create_associated_token_account_idempotent(payer, payer, &WSOL, &TOK),
        create_associated_token_account_idempotent(payer, payer, sharp, &TOK),
        claim,
        spl_token_interface::instruction::close_account(&TOK, &wsol, &vault_pda(sharp), payer, &[]).unwrap(),
    ]
}

/// A plain swap on the pool. Used by the local tests to generate fees; not part of launch.
pub fn swap_ix(payer: &Pubkey, sharp: &Pubkey, nft_mint: &Pubkey, sol_in: bool, amount_in: u64) -> Instruction {
    let k = pool_keys(sharp, nft_mint);
    let (a, b) = (ata(payer, sharp, &TOK), ata(payer, &WSOL, &TOK));
    let (input, output) = if sol_in { (b, a) } else { (a, b) };
    let mut d = vec![248, 198, 158, 145, 225, 117, 135, 200];
    d.extend_from_slice(&amount_in.to_le_bytes());
    d.extend_from_slice(&0u64.to_le_bytes());
    Instruction::new_with_bytes(
        CP_AMM,
        &d,
        vec![
            AccountMeta::new_readonly(CP_AMM_AUTHORITY, false),
            AccountMeta::new(k.pool, false),
            AccountMeta::new(input, false),
            AccountMeta::new(output, false),
            AccountMeta::new(k.vault_a, false),
            AccountMeta::new(k.vault_b, false),
            AccountMeta::new_readonly(*sharp, false),
            AccountMeta::new_readonly(WSOL, false),
            AccountMeta::new_readonly(*payer, true),
            AccountMeta::new_readonly(TOK, false),
            AccountMeta::new_readonly(TOK, false),
            AccountMeta::new_readonly(CP_AMM, false), // no referral
            AccountMeta::new_readonly(k.event_authority, false),
            AccountMeta::new_readonly(CP_AMM, false),
        ],
    )
}

// ------------------------------------------------------------------ 5. crank

/// SyncNative on the vault's wrapped SOL account. Goes in front of the first crank in
/// every crank transaction. Anyone can send lamports to that account with a plain
/// transfer; until the account is synced the crank's own wrap counts them, its
/// "wrapped SOL is back where it started" check fails (WrongSpend), and every swap
/// slot is stuck. With the sync in the same transaction nobody can get in between.
pub fn sync_vault_wsol_ix(sharp: &Pubkey) -> Instruction {
    spl_token_interface::instruction::sync_native(&TOK, &ata(&vault_pda(sharp), &WSOL, &TOK)).unwrap()
}

/// The vault's `crank` instruction around a swap instruction built elsewhere (Jupiter's
/// swap-instructions API, or the mock in tests). `slot` 0..4 buys a leg, 5 is the buy
/// and burn, 6 is the liquidity slot (the swap must deliver SHARP to the lp address's
/// SHARP account). The vault is the swap's authority; the program signs for it, so the
/// signer flag is cleared here. Refused: a swap that names any other signer, or that
/// names the cranker's wallet at all. The cranker pays the transaction fee and nothing
/// in the swap may reach its accounts.
#[allow(clippy::too_many_arguments)]
pub fn crank_ix(
    cranker: &Pubkey,
    sharp: &Pubkey,
    mints: &[Pubkey; 5],
    programs: &[Pubkey; 5],
    slot: u8,
    amount_in: u64,
    min_out: u64,
    swap_program: &Pubkey,
    swap_accounts: &[AccountMeta],
    swap_data: Vec<u8>,
) -> Result<Instruction, String> {
    let vault = vault_pda(sharp);
    for m in swap_accounts {
        if m.is_signer && m.pubkey != vault {
            return Err(format!("the swap names {} as a signer; only the vault may sign", m.pubkey));
        }
        if m.pubkey == *cranker {
            return Err("the swap names the cranker's own wallet; refused".into());
        }
    }
    let mut metas = sharp_vault::accounts::Crank {
        cranker: *cranker,
        vault,
        wsol_vault: ata(&vault, &WSOL, &TOK),
        token_program: TOK,
        swap_program: *swap_program,
        system_program: SYSTEM,
    }
    .to_account_metas(None);
    for i in 0..5 {
        metas.push(AccountMeta::new(ata(&vault, &mints[i], &programs[i]), false));
    }
    // The vault's own SHARP account goes with every crank; the program checks it each time.
    let own_sharp = ata(&vault, sharp, &TOK);
    metas.push(if slot == 5 { AccountMeta::new(own_sharp, false) } else { AccountMeta::new_readonly(own_sharp, false) });
    if slot == 5 {
        metas.push(AccountMeta::new(*sharp, false));
    }
    if slot == 6 {
        let lp = lp_pda(sharp);
        metas.push(AccountMeta::new(ata(&lp, sharp, &TOK), false));
        metas.push(AccountMeta::new(ata(&lp, &WSOL, &TOK), false));
    }
    if slot == 5 || slot == 6 {
        metas.push(AccountMeta::new_readonly(pool_keys(sharp, &Pubkey::default()).pool, false));
    }
    metas.extend(swap_accounts.iter().map(|m| AccountMeta { pubkey: m.pubkey, is_signer: false, is_writable: m.is_writable }));
    Ok(Instruction::new_with_bytes(
        sharp_vault::id(),
        &sharp_vault::instruction::Crank { leg: slot, amount_in, min_out, swap_data }.data(),
        metas,
    ))
}

/// Pulls the swap instruction out of a Jupiter swap-instructions response.
pub fn parse_jupiter_swap(json: &serde_json::Value) -> Result<(Pubkey, Vec<AccountMeta>, Vec<u8>, Vec<Pubkey>), String> {
    use base64::Engine;
    let ix = json.get("swapInstruction").ok_or("no swapInstruction in the response")?;
    let key = |v: &serde_json::Value| -> Result<Pubkey, String> {
        v.as_str().ok_or("bad address")?.parse::<Pubkey>().map_err(|e| e.to_string())
    };
    let program = key(&ix["programId"])?;
    let mut metas = vec![];
    for a in ix["accounts"].as_array().ok_or("no accounts")? {
        metas.push(AccountMeta {
            pubkey: key(&a["pubkey"])?,
            is_signer: a["isSigner"].as_bool().unwrap_or(false),
            is_writable: a["isWritable"].as_bool().unwrap_or(false),
        });
    }
    let data = base64::engine::general_purpose::STANDARD
        .decode(ix["data"].as_str().ok_or("no data")?)
        .map_err(|e| e.to_string())?;
    let mut tables = vec![];
    if let Some(list) = json["addressLookupTableAddresses"].as_array() {
        for t in list {
            tables.push(key(t)?);
        }
    }
    Ok((program, metas, data, tables))
}

/// Reference rate for initialize: token base units per lamport, times RATE_SCALE.
pub fn rate_from_quote(in_lamports: u64, out_units: u64) -> u128 {
    out_units as u128 * sharp_vault::RATE_SCALE / in_lamports as u128
}

pub const USDC: Pubkey = pubkey!("EPjFWdd5AufqSSqeM2qN1xzybapC8G4wEGGkZwyTDt1v");
pub const USDT: Pubkey = pubkey!("Es9vMFrzaCERmJfrF4H2FYD4KCoNkY11McCe8BenwNYB");

/// Jupiter's setup instructions that only create token accounts (for a route's
/// in-between token, owned by the vault). The vault cannot pay for them, so the
/// cranker does, and only for accounts owned by `owner` (the vault) of a mint in
/// `mints` under one of the two token programs. Anything else in the setup list is
/// dropped, so the API cannot make the cranker pay rent for accounts of its choosing.
pub fn parse_jupiter_setup(json: &serde_json::Value, cranker: &Pubkey, owner: &Pubkey, mints: &[Pubkey]) -> Vec<Instruction> {
    let ata_program = spl_associated_token_account_interface::program::id();
    let mut out = vec![];
    for ix in json["setupInstructions"].as_array().cloned().unwrap_or_default() {
        if ix["programId"].as_str() != Some(&ata_program.to_string()) {
            continue;
        }
        let Some(accts) = ix["accounts"].as_array() else { continue };
        let keys: Vec<Pubkey> = accts.iter().filter_map(|a| a["pubkey"].as_str()?.parse().ok()).collect();
        if keys.len() != 6 {
            continue;
        }
        // keys: payer, account, owner, mint, system program, token program
        if keys[2] != *owner || !mints.contains(&keys[3]) || (keys[5] != TOK && keys[5] != T22) {
            continue;
        }
        out.push(create_associated_token_account_idempotent(cranker, &keys[2], &keys[3], &keys[5]));
    }
    out
}

/// What each slot is owed once the vault's unallocated SOL is split (the same sum the
/// program does at the start of a crank). `spendable` = vault lamports minus its rent.
pub fn plan(owed: [u64; 7], burn_bps: u16, lp_bps: u16, spendable: u64) -> [u64; 7] {
    let tracked: u64 = owed.iter().sum();
    let fresh = spendable.saturating_sub(tracked);
    let to_burn = (fresh as u128 * burn_bps as u128 / 10_000) as u64;
    let to_lp = (fresh as u128 * lp_bps as u128 / 10_000) as u64;
    let share = (fresh - to_burn - to_lp) / 5;
    let mut out = owed;
    for o in out.iter_mut().take(5) {
        *o += share;
    }
    out[5] += to_burn;
    out[6] += to_lp;
    out
}
