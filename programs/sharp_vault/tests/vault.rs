//! Local LiteSVM tests for the SHARP v2 vault. Nothing here touches a real cluster.
//!
//! Components: four Token-2022 mints and one legacy mint (leg 3). SHARP: legacy SPL
//! Token, fixed supply, mint authority already removed. Swaps go through the local
//! mock swap program (the `test-swap` build whitelists it instead of Jupiter).

use {
    anchor_lang::{
        solana_program::{
            instruction::{AccountMeta, Instruction},
            pubkey::Pubkey,
        },
        AccountDeserialize, InstructionData, ToAccountMetas,
    },
    litesvm::{
        types::{FailedTransactionMetadata, TransactionMetadata},
        LiteSVM,
    },
    mock_swap::Op,
    sharp_vault::{
        decayed_rate, floor_of, pool_rate, CP_AMM_ID, DECAY_BPS_PER_HOUR, MAX_DECAY_BPS, MAX_RAISE_BPS,
        MAX_TOTAL_DECAY_BPS, MIN_LEG_LAMPORTS, MIN_POOL_LAMPORTS, POOL_COOLDOWN_SLOTS, RATE_SCALE, REF_MIN_LAMPORTS,
        SLOW_DECAY_BPS_PER_DAY, TOLERANCE_BPS, WSOL_MINT,
    },
    solana_keypair::Keypair,
    solana_message::{Message, VersionedMessage},
    solana_signer::Signer,
    solana_transaction::versioned::VersionedTransaction,
    spl_associated_token_account_interface::{
        address::get_associated_token_address_with_program_id,
        instruction::create_associated_token_account,
    },
};

const LEGS: usize = 5;
const DECIMALS: [u8; LEGS] = [8, 8, 8, 6, 8];
/// Token base units per lamport, times RATE_SCALE (so leg 0 pays 0.05 units per lamport).
const RATES: [u128; 5] = [RATE_SCALE / 20, RATE_SCALE / 7, RATE_SCALE / 3, RATE_SCALE / 1000, RATE_SCALE / 11];
/// SHARP/SOL pool depth in the tests that use the burn and liquidity slots: 1,000 SOL,
/// at about 50 SHARP base units per lamport. Largest crank is 0.25% of it: 2.5 SOL.
const DEPTH: u64 = 1_000 * SOL;
const SUPPLY: u64 = 1_000_000_000 * 1_000_000;
const SOL: u64 = 1_000_000_000;

/// Loosening of a stock leg's reference `hours` after its last reset, in basis points,
/// from the program's own constants (so the tests follow whatever cap is built).
fn lost_bps_after(hours: i64) -> u128 {
    let h = hours as u128;
    let fast_hours = MAX_DECAY_BPS / DECAY_BPS_PER_HOUR;
    let lost = if h <= fast_hours { DECAY_BPS_PER_HOUR * h } else { MAX_DECAY_BPS + SLOW_DECAY_BPS_PER_DAY * (h - fast_hours) / 24 };
    lost.min(MAX_TOTAL_DECAY_BPS)
}
/// The lowest a stock floor can ever be, in basis points of the reference.
const WORST_FLOOR_BPS: u128 = (10_000 - MAX_TOTAL_DECAY_BPS) * (10_000 - TOLERANCE_BPS) / 10_000;

const BAD_ACCOUNTS: u32 = 6000;
const BAD_MINT: u32 = 6001;
const BAD_VAULT: u32 = 6002;
const SHARP_NOT_FINAL: u32 = 6003;
const ZERO_RATE: u32 = 6004;
const BAD_LEG: u32 = 6005;
const TOO_SMALL: u32 = 6006;
const NOT_OWED: u32 = 6007;
const BAD_SWAP_PROGRAM: u32 = 6008;
const WRONG_SPEND: u32 = 6009;
const VAULT_TAMPERED: u32 = 6010;
const MIN_OUT: u32 = 6011;
const BELOW_FLOOR: u32 = 6012;
const ZERO_AMOUNT: u32 = 6013;
const BAD_BURN_BPS: u32 = 6015;
const BAD_REDEEM_FEE: u32 = 6016;
const BAD_LP_BPS: u32 = 6017;
const BAD_POSITION: u32 = 6018;
const TOO_BIG: u32 = 6020;
const TOO_SOON: u32 = 6021;

const VAULT_SO: &[u8] = include_bytes!(concat!(env!("CARGO_TARGET_TMPDIR"), "/../test-deploy/sharp_vault.so"));
const MOCK_SO: &[u8] = include_bytes!(concat!(env!("CARGO_TARGET_TMPDIR"), "/../test-deploy/mock_swap.so"));
const T22: Pubkey = spl_token_2022_interface::ID;
const TOK: Pubkey = spl_token_interface::ID;

type TxResult = Result<TransactionMetadata, FailedTransactionMetadata>;

fn send(svm: &mut LiteSVM, ixs: &[Instruction], signers: &[&Keypair]) -> TxResult {
    svm.expire_blockhash();
    let mut all = vec![Instruction::new_with_bytes(
        "ComputeBudget111111111111111111111111111111".parse().unwrap(),
        &[&[2u8][..], &600_000u32.to_le_bytes()].concat(),
        vec![],
    )];
    all.extend_from_slice(ixs);
    let msg = Message::new_with_blockhash(&all, Some(&signers[0].pubkey()), &svm.latest_blockhash());
    let tx = VersionedTransaction::try_new(VersionedMessage::Legacy(msg), signers).unwrap();
    svm.send_transaction(tx)
}

#[track_caller]
fn expect_custom(res: TxResult, code: u32) {
    match res {
        Ok(_) => panic!("expected failure Custom({code}), but the transaction succeeded"),
        Err(e) => {
            let s = format!("{:?}", e.err);
            assert!(s.contains(&format!("Custom({code})")), "expected Custom({code}), got {s}\nlogs: {:#?}", e.meta.logs);
        }
    }
}

fn balance(svm: &LiteSVM, token_account: &Pubkey) -> u64 {
    let acc = svm.get_account(token_account).expect("token account exists");
    u64::from_le_bytes(acc.data[64..72].try_into().unwrap())
}
fn supply(svm: &LiteSVM, mint: &Pubkey) -> u64 {
    u64::from_le_bytes(svm.get_account(mint).unwrap().data[36..44].try_into().unwrap())
}
fn lamports(svm: &LiteSVM, key: &Pubkey) -> u64 {
    svm.get_account(key).map(|a| a.lamports).unwrap_or(0)
}
fn ata(wallet: &Pubkey, mint: &Pubkey, program: &Pubkey) -> Pubkey {
    get_associated_token_address_with_program_id(wallet, mint, program)
}
fn create_ata(svm: &mut LiteSVM, payer: &Keypair, wallet: &Pubkey, mint: &Pubkey, program: &Pubkey) -> Pubkey {
    let ix = create_associated_token_account(&payer.pubkey(), wallet, mint, program);
    send(svm, &[ix], &[payer]).expect("create ata");
    ata(wallet, mint, program)
}

fn create_mint(svm: &mut LiteSVM, payer: &Keypair, decimals: u8, program: Pubkey) -> Keypair {
    let mint = Keypair::new();
    let space = 82usize;
    let ixs = vec![
        solana_system_interface::instruction::create_account(
            &payer.pubkey(),
            &mint.pubkey(),
            svm.minimum_balance_for_rent_exemption(space),
            space as u64,
            &program,
        ),
        if program == T22 {
            spl_token_2022_interface::instruction::initialize_mint2(&T22, &mint.pubkey(), &payer.pubkey(), None, decimals).unwrap()
        } else {
            spl_token_interface::instruction::initialize_mint2(&TOK, &mint.pubkey(), &payer.pubkey(), None, decimals).unwrap()
        },
    ];
    send(svm, &ixs, &[payer, &mint]).expect("create mint");
    mint
}

fn mint_to(svm: &mut LiteSVM, authority: &Keypair, program: &Pubkey, mint: &Pubkey, to: &Pubkey, amount: u64) {
    let ix = if *program == T22 {
        spl_token_2022_interface::instruction::mint_to(&T22, mint, to, &authority.pubkey(), &[], amount).unwrap()
    } else {
        spl_token_interface::instruction::mint_to(&TOK, mint, to, &authority.pubkey(), &[], amount).unwrap()
    };
    send(svm, &[ix], &[authority]).expect("mint_to");
}

struct Env {
    svm: LiteSVM,
    admin: Keypair,
    sharp: Keypair,
    vault: Pubkey,
    mints: [Pubkey; LEGS],
    programs: [Pubkey; LEGS],
    vaults: [Pubkey; LEGS],
    wsol_vault: Pubkey,
    pool: Pubkey,
    pool_legs: [Pubkey; LEGS],
    pool_wsol: Pubkey,
}

fn vault_pda(sharp: &Pubkey) -> Pubkey {
    Pubkey::find_program_address(&[b"vault", sharp.as_ref()], &sharp_vault::id()).0
}

fn base() -> (LiteSVM, Keypair) {
    let mut svm = LiteSVM::new();
    svm.add_program(sharp_vault::id(), VAULT_SO).unwrap();
    svm.add_program(mock_swap::id(), MOCK_SO).unwrap();
    // The wrapped SOL mint, as it exists on every cluster.
    let mut data = vec![0u8; 82];
    data[44] = 9;
    data[45] = 1;
    svm.set_account(
        WSOL_MINT,
        solana_account::Account { lamports: 1_461_600, data, owner: TOK, executable: false, rent_epoch: 0 },
    )
    .unwrap();
    let admin = Keypair::new();
    svm.airdrop(&admin.pubkey(), 100_000 * SOL).unwrap();
    // A live cluster's slot number is far past the cooldowns.
    svm.warp_to_slot(100_000);
    (svm, admin)
}

/// A finished SHARP mint: whole supply in `admin`'s account, authority removed.
fn make_sharp(svm: &mut LiteSVM, admin: &Keypair, revoke: bool) -> Keypair {
    let sharp = create_mint(svm, admin, 6, TOK);
    let acct = create_ata(svm, admin, &admin.pubkey(), &sharp.pubkey(), &TOK);
    mint_to(svm, admin, &TOK, &sharp.pubkey(), &acct, SUPPLY);
    if revoke {
        let ix = spl_token_interface::instruction::set_authority(
            &TOK,
            &sharp.pubkey(),
            None,
            spl_token_interface::instruction::AuthorityType::MintTokens,
            &admin.pubkey(),
            &[],
        )
        .unwrap();
        send(svm, &[ix], &[admin]).expect("revoke");
    }
    sharp
}

fn initialize_ix(payer: &Pubkey, sharp: &Pubkey, rates: [u128; 5], mints: &[Pubkey]) -> Instruction {
    initialize_ix_burn(payer, sharp, rates, mints, 0)
}
fn initialize_ix_burn(payer: &Pubkey, sharp: &Pubkey, rates: [u128; 5], mints: &[Pubkey], burn_bps: u16) -> Instruction {
    initialize_ix_full(payer, sharp, rates, mints, burn_bps, 0)
}
fn initialize_ix_full(payer: &Pubkey, sharp: &Pubkey, rates: [u128; 5], mints: &[Pubkey], burn_bps: u16, redeem_fee_bps: u16) -> Instruction {
    initialize_ix_lp(payer, sharp, rates, mints, burn_bps, 0, redeem_fee_bps)
}
fn initialize_ix_lp(payer: &Pubkey, sharp: &Pubkey, rates: [u128; 5], mints: &[Pubkey], burn_bps: u16, lp_bps: u16, redeem_fee_bps: u16) -> Instruction {
    let mut metas = sharp_vault::accounts::Initialize {
        payer: *payer,
        vault: vault_pda(sharp),
        sharp_mint: *sharp,
        system_program: Pubkey::default(),
    }
    .to_account_metas(None);
    metas.extend(mints.iter().map(|m| AccountMeta::new_readonly(*m, false)));
    Instruction::new_with_bytes(sharp_vault::id(), &sharp_vault::instruction::Initialize { ref_rates: rates, burn_bps, lp_bps, redeem_fee_bps }.data(), metas)
}

fn make_mints(svm: &mut LiteSVM, admin: &Keypair) -> ([Pubkey; LEGS], [Pubkey; LEGS]) {
    let mut mints = [Pubkey::default(); LEGS];
    let mut programs = [T22; LEGS];
    programs[3] = TOK;
    for i in 0..LEGS {
        mints[i] = create_mint(svm, admin, DECIMALS[i], programs[i]).pubkey();
    }
    (mints, programs)
}

fn env() -> Env {
    env_burn(0)
}
fn env_burn(burn_bps: u16) -> Env {
    env_full(burn_bps, 0)
}
fn env_full(burn_bps: u16, redeem_fee_bps: u16) -> Env {
    env_lp(burn_bps, 0, redeem_fee_bps)
}
fn env_lp(burn_bps: u16, lp_bps: u16, redeem_fee_bps: u16) -> Env {
    let (mut svm, admin) = base();
    let (mints, programs) = make_mints(&mut svm, &admin);
    let sharp = make_sharp(&mut svm, &admin, true);
    let ix = initialize_ix_lp(&admin.pubkey(), &sharp.pubkey(), RATES, &mints, burn_bps, lp_bps, redeem_fee_bps);
    send(&mut svm, &[ix], &[&admin, &sharp]).expect("initialize");
    let vault = vault_pda(&sharp.pubkey());
    let pool = Pubkey::find_program_address(&[b"pool"], &mock_swap::id()).0;
    let mut vaults = [Pubkey::default(); LEGS];
    let mut pool_legs = [Pubkey::default(); LEGS];
    for i in 0..LEGS {
        vaults[i] = create_ata(&mut svm, &admin, &vault, &mints[i], &programs[i]);
        pool_legs[i] = create_ata(&mut svm, &admin, &pool, &mints[i], &programs[i]);
        mint_to(&mut svm, &admin, &programs[i], &mints[i], &pool_legs[i], u64::MAX / 4);
    }
    let wsol_vault = create_ata(&mut svm, &admin, &vault, &WSOL_MINT, &TOK);
    let pool_wsol = create_ata(&mut svm, &admin, &pool, &WSOL_MINT, &TOK);
    Env { svm, admin, sharp, vault, mints, programs, vaults, wsol_vault, pool, pool_legs, pool_wsol }
}

impl Env {
    fn state(&self) -> sharp_vault::Vault {
        let acc = self.svm.get_account(&self.vault).unwrap();
        sharp_vault::Vault::try_deserialize(&mut &acc.data[..]).unwrap()
    }
    fn rent(&self) -> u64 {
        self.svm.minimum_balance_for_rent_exemption(self.svm.get_account(&self.vault).unwrap().data.len())
    }
    fn pending(&self) -> u64 {
        lamports(&self.svm, &self.vault) - self.rent()
    }
    /// Anyone sends SOL to the vault with a plain transfer.
    fn deposit(&mut self, amount: u64) {
        let ix = solana_system_interface::instruction::transfer(&self.admin.pubkey(), &self.vault, amount);
        send(&mut self.svm, &[ix], &[&self.admin]).expect("deposit");
    }
    /// Put a SHARP/SOL pool account (owned by the pool program) at the vault's pool
    /// address, priced at about `rate` SHARP base units per lamport (times RATE_SCALE)
    /// and holding `depth` lamports at that price. Returns the exact pool rate.
    fn set_amm(&mut self, rate: u128, depth: u64) -> u128 {
        let sqrt_price = (18446744073709551616.0 * (RATE_SCALE as f64 / rate as f64).sqrt()) as u128;
        let liquidity = ((depth as u128) << 64) / sqrt_price * (1u128 << 64);
        let mut data = vec![0u8; 1112];
        data[sharp_vault::POOL_LIQUIDITY_OFFSET..][..16].copy_from_slice(&liquidity.to_le_bytes());
        data[sharp_vault::POOL_SQRT_PRICE_OFFSET..][..16].copy_from_slice(&sqrt_price.to_le_bytes());
        let amm = self.state().pool;
        self.svm
            .set_account(amm, solana_account::Account { lamports: 10_000_000, data, owner: CP_AMM_ID, executable: false, rent_epoch: 0 })
            .unwrap();
        pool_rate(sqrt_price).unwrap()
    }
    fn skip_slots(&mut self, n: u64) {
        let slot = self.svm.get_sysvar::<solana_clock::Clock>().slot;
        let now = self.now();
        self.svm.warp_to_slot(slot + n);
        let mut c = self.svm.get_sysvar::<solana_clock::Clock>();
        c.unix_timestamp = now;
        self.svm.set_sysvar(&c);
    }
    fn cooldown(&mut self) {
        self.skip_slots(POOL_COOLDOWN_SLOTS);
    }
    fn now(&self) -> i64 {
        self.svm.get_sysvar::<solana_clock::Clock>().unix_timestamp
    }
    fn wait(&mut self, secs: i64) {
        let mut c = self.svm.get_sysvar::<solana_clock::Clock>();
        c.unix_timestamp += secs;
        self.svm.set_sysvar(&c);
    }
    /// Tokens out for `amount_in` lamports at `bps` of the starting rate.
    fn out_at(&self, leg: usize, amount_in: u64, bps: u128) -> u64 {
        (amount_in as u128 * RATES[leg] * bps / 10_000 / RATE_SCALE) as u64
    }
    /// The honest swap: take `amount_in` wrapped SOL, give `out` of the leg token.
    fn swap_ops(&self, leg: usize, amount_in: u64, out: u64) -> (Vec<Op>, Vec<AccountMeta>) {
        (
            vec![Op::Take(amount_in), Op::Give(out)],
            vec![
                AccountMeta::new_readonly(WSOL_MINT, false),
                AccountMeta::new(self.wsol_vault, false),
                AccountMeta::new(self.pool_wsol, false),
                AccountMeta::new_readonly(self.mints[leg], false),
                AccountMeta::new(self.pool_legs[leg], false),
                AccountMeta::new(self.vaults[leg], false),
            ],
        )
    }
    fn crank_ix(&self, cranker: &Pubkey, leg: u8, amount_in: u64, min_out: u64, ops: Vec<Op>, op_accounts: Vec<AccountMeta>) -> Instruction {
        self.crank_ix_with(cranker, leg, amount_in, min_out, ops, op_accounts, mock_swap::id(), self.vaults, self.wsol_vault)
    }
    #[allow(clippy::too_many_arguments)]
    fn crank_ix_with(
        &self,
        cranker: &Pubkey,
        leg: u8,
        amount_in: u64,
        min_out: u64,
        ops: Vec<Op>,
        op_accounts: Vec<AccountMeta>,
        swap_program: Pubkey,
        vaults: [Pubkey; LEGS],
        wsol_vault: Pubkey,
    ) -> Instruction {
        let mut metas = sharp_vault::accounts::Crank {
            cranker: *cranker,
            vault: self.vault,
            wsol_vault,
            token_program: TOK,
            swap_program,
            system_program: Pubkey::default(),
        }
        .to_account_metas(None);
        metas.extend(vaults.iter().map(|v| AccountMeta::new(*v, false)));
        // The vault's own SHARP account goes with every crank.
        metas.push(AccountMeta::new_readonly(ata(&self.vault, &self.sharp.pubkey(), &TOK), false));
        // The swap instruction's accounts: authority, pool, token program, then the ops'.
        metas.push(AccountMeta::new_readonly(self.vault, false));
        metas.push(AccountMeta::new_readonly(self.pool, false));
        metas.push(AccountMeta::new_readonly(TOK, false));
        metas.extend(op_accounts);
        metas.push(AccountMeta::new_readonly(T22, false));
        let swap_data = mock_swap::instruction::Run { ops }.data();
        Instruction::new_with_bytes(
            sharp_vault::id(),
            &sharp_vault::instruction::Crank { leg, amount_in, min_out, swap_data }.data(),
            metas,
        )
    }
    /// Honest crank of `amount_in` on `leg` at `bps` of the starting rate, by a stranger.
    fn crank(&mut self, leg: usize, amount_in: u64, bps: u128) -> TxResult {
        let out = self.out_at(leg, amount_in, bps);
        let (ops, accts) = self.swap_ops(leg, amount_in, out);
        self.crank_ops(leg, amount_in, out, ops, accts)
    }
    fn crank_ops(&mut self, leg: usize, amount_in: u64, min_out: u64, ops: Vec<Op>, accts: Vec<AccountMeta>) -> TxResult {
        let stranger = Keypair::new();
        self.svm.airdrop(&stranger.pubkey(), SOL).unwrap();
        let ix = self.crank_ix(&stranger.pubkey(), leg as u8, amount_in, min_out, ops, accts);
        send(&mut self.svm, &[ix], &[&stranger])
    }
    /// A holder with `amount` SHARP and an account for every component.
    fn holder(&mut self, amount: u64) -> (Keypair, Pubkey, [Pubkey; LEGS]) {
        let kp = Keypair::new();
        self.svm.airdrop(&kp.pubkey(), SOL).unwrap();
        let sharp_acct = create_ata(&mut self.svm, &self.admin, &kp.pubkey(), &self.sharp.pubkey(), &TOK);
        let from = ata(&self.admin.pubkey(), &self.sharp.pubkey(), &TOK);
        let ix = spl_token_interface::instruction::transfer(&TOK, &from, &sharp_acct, &self.admin.pubkey(), &[], amount).unwrap();
        send(&mut self.svm, &[ix], &[&self.admin]).expect("fund holder");
        let mut comp = [Pubkey::default(); LEGS];
        for i in 0..LEGS {
            comp[i] = create_ata(&mut self.svm, &self.admin, &kp.pubkey(), &self.mints[i], &self.programs[i]);
        }
        (kp, sharp_acct, comp)
    }
    fn redeem_ix(&self, user: &Pubkey, user_sharp: &Pubkey, comp: &[Pubkey; LEGS], amount: u64, skip_mask: u8) -> Instruction {
        let mut metas = sharp_vault::accounts::Redeem {
            user: *user,
            vault: self.vault,
            sharp_mint: self.sharp.pubkey(),
            user_sharp: *user_sharp,
            sharp_token_program: TOK,
        }
        .to_account_metas(None);
        for i in 0..LEGS {
            metas.push(AccountMeta::new_readonly(self.mints[i], false));
            metas.push(AccountMeta::new(comp[i], false));
            metas.push(AccountMeta::new(self.vaults[i], false));
        }
        metas.push(AccountMeta::new_readonly(T22, false));
        Instruction::new_with_bytes(sharp_vault::id(), &sharp_vault::instruction::Redeem { amount, skip_mask }.data(), metas)
    }
    /// Redeem with the admin paying the fee, so the holder's SOL change is exact.
    fn redeem(&mut self, h: &(Keypair, Pubkey, [Pubkey; LEGS]), amount: u64, skip_mask: u8) -> TxResult {
        let ix = self.redeem_ix(&h.0.pubkey(), &h.1, &h.2, amount, skip_mask);
        let admin = self.admin.insecure_clone();
        send(&mut self.svm, &[ix], &[&admin, &h.0])
    }
}

// ---------------------------------------------------------------- initialize

#[test]
fn initialize_records_the_five_mints_and_rates() {
    let e = env();
    let v = e.state();
    assert_eq!(v.sharp_mint, e.sharp.pubkey());
    assert_eq!(v.mints, e.mints);
    assert_eq!(v.token_programs, e.programs);
    assert_eq!(v.ref_rate, RATES);
    assert_eq!(v.owed, [0; 7]);
}

#[test]
fn initialize_needs_the_mint_keypair_to_sign() {
    let (mut svm, admin) = base();
    let (mints, _) = make_mints(&mut svm, &admin);
    let sharp = make_sharp(&mut svm, &admin, true);
    let mut ix = initialize_ix(&admin.pubkey(), &sharp.pubkey(), RATES, &mints);
    ix.accounts[2].is_signer = false;
    let res = send(&mut svm, &[ix], &[&admin]);
    assert!(res.is_err(), "a stranger must not be able to open the vault for someone else's token");
}

#[test]
fn initialize_refuses_a_mint_that_can_still_be_minted() {
    let (mut svm, admin) = base();
    let (mints, _) = make_mints(&mut svm, &admin);
    let sharp = make_sharp(&mut svm, &admin, false);
    let ix = initialize_ix(&admin.pubkey(), &sharp.pubkey(), RATES, &mints);
    expect_custom(send(&mut svm, &[ix], &[&admin, &sharp]), SHARP_NOT_FINAL);
}

#[test]
fn initialize_refuses_bad_inputs_and_cannot_run_twice() {
    let (mut svm, admin) = base();
    let (mints, _) = make_mints(&mut svm, &admin);
    let sharp = make_sharp(&mut svm, &admin, true);
    let mut dup = mints;
    dup[4] = dup[0];
    let ix = initialize_ix(&admin.pubkey(), &sharp.pubkey(), RATES, &dup);
    expect_custom(send(&mut svm, &[ix], &[&admin, &sharp]), BAD_MINT);
    let ix = initialize_ix(&admin.pubkey(), &sharp.pubkey(), RATES, &mints[..4]);
    expect_custom(send(&mut svm, &[ix], &[&admin, &sharp]), BAD_ACCOUNTS);
    let mut zero = RATES;
    zero[2] = 0;
    let ix = initialize_ix(&admin.pubkey(), &sharp.pubkey(), zero, &mints);
    expect_custom(send(&mut svm, &[ix], &[&admin, &sharp]), ZERO_RATE);
    let mut wsol = mints;
    wsol[1] = WSOL_MINT;
    let ix = initialize_ix(&admin.pubkey(), &sharp.pubkey(), RATES, &wsol);
    expect_custom(send(&mut svm, &[ix], &[&admin, &sharp]), BAD_MINT);
    let ix = initialize_ix(&admin.pubkey(), &sharp.pubkey(), RATES, &mints);
    send(&mut svm, &[ix.clone()], &[&admin, &sharp]).expect("first initialize");
    assert!(send(&mut svm, &[ix], &[&admin, &sharp]).is_err(), "second initialize must fail");
}

// --------------------------------------------------------------------- crank

#[test]
fn crank_splits_sol_five_ways_and_buys_one_leg() {
    let mut e = env();
    e.deposit(5 * SOL + 3);
    let out = e.out_at(0, SOL, 10_000);
    e.crank(0, SOL, 10_000).expect("crank leg 0");
    let v = e.state();
    assert_eq!(v.owed[..5], [0, SOL, SOL, SOL, SOL], "20% each, leg 0 spent");
    assert_eq!(balance(&e.svm, &e.vaults[0]), out);
    assert_eq!(balance(&e.svm, &e.wsol_vault), 0);
    assert_eq!(balance(&e.svm, &e.pool_wsol), SOL);
    assert_eq!(e.pending(), 4 * SOL + 3);
}

#[test]
fn all_five_legs_get_bought_with_equal_sol() {
    let mut e = env();
    e.deposit(10 * SOL);
    for leg in 0..LEGS {
        e.crank(leg, 2 * SOL, 10_000).expect("crank");
        assert_eq!(balance(&e.svm, &e.vaults[leg]), e.out_at(leg, 2 * SOL, 10_000));
    }
    assert_eq!(e.state().owed, [0; 7]);
    assert_eq!(e.pending(), 0);
    assert_eq!(balance(&e.svm, &e.pool_wsol), 10 * SOL);
}

#[test]
fn later_deposits_are_split_on_top_of_what_is_still_owed() {
    let mut e = env();
    e.deposit(5 * SOL);
    e.crank(0, SOL / 2, 10_000).expect("partial crank");
    assert_eq!(e.state().owed[..5], [SOL / 2, SOL, SOL, SOL, SOL]);
    e.deposit(10 * SOL);
    e.crank(1, 3 * SOL, 10_000).expect("crank after second deposit");
    assert_eq!(e.state().owed[..5], [SOL / 2 + 2 * SOL, 0, 3 * SOL, 3 * SOL, 3 * SOL]);
}

#[test]
fn crank_refuses_more_than_the_leg_is_owed_or_dust() {
    let mut e = env();
    e.deposit(5 * SOL);
    expect_custom(e.crank(0, SOL + 1, 10_000), NOT_OWED);
    expect_custom(e.crank(0, MIN_LEG_LAMPORTS - 1, 10_000), TOO_SMALL);
    let (ops, accts) = e.swap_ops(0, SOL, 1);
    let stranger = Keypair::new();
    e.svm.airdrop(&stranger.pubkey(), SOL).unwrap();
    let ix = e.crank_ix(&stranger.pubkey(), 7, SOL, 1, ops, accts);
    expect_custom(send(&mut e.svm, &[ix], &[&stranger]), BAD_LEG);
    // Nothing owed at all once the vault is empty.
    let mut e = env();
    expect_custom(e.crank(0, MIN_LEG_LAMPORTS, 10_000), NOT_OWED);
}

#[test]
fn crank_enforces_the_callers_min_out() {
    let mut e = env();
    e.deposit(5 * SOL);
    let out = e.out_at(2, SOL, 10_000);
    let (ops, accts) = e.swap_ops(2, SOL, out);
    expect_custom(e.crank_ops(2, SOL, out + 1, ops, accts), MIN_OUT);
}

#[test]
fn crank_refuses_a_price_below_the_floor_even_with_min_out_zero() {
    let mut e = env();
    e.deposit(5 * SOL);
    // 1% under the reference is the limit.
    let bad = e.out_at(1, SOL, 9_899);
    let (ops, accts) = e.swap_ops(1, SOL, bad);
    expect_custom(e.crank_ops(1, SOL, 0, ops, accts), BELOW_FLOOR);
    e.crank(1, SOL, 9_901).expect("just inside the tolerance");
    // A crank inside the tolerance does not move the reference down.
    assert_eq!(e.state().ref_rate[1], RATES[1]);
}

#[test]
fn repeated_cheap_cranks_cannot_walk_the_floor_down() {
    let mut e = env();
    e.deposit(50 * SOL);
    let t0 = e.state().ref_time[0];
    for _ in 0..5 {
        e.crank(0, SOL, 9_901).expect("inside tolerance");
    }
    assert_eq!((e.state().ref_rate[0], e.state().ref_time[0]), (RATES[0], t0));
    expect_custom(e.crank(0, SOL, 9_890), BELOW_FLOOR);
}

#[test]
fn the_floor_loosens_fast_to_ten_percent_then_slowly_and_a_sized_crank_winds_it_back() {
    let mut e = env();
    e.deposit(50 * SOL);
    expect_custom(e.crank(0, SOL, 9_500), BELOW_FLOOR);
    // 0.5% an hour: after 16 hours the reference is 8% lower, the floor 8.92% lower.
    e.wait(16 * 3600);
    let v = e.state();
    assert_eq!(decayed_rate(v.ref_rate[0], v.ref_time[0], e.now()), RATES[0] / 100 * 92);
    expect_custom(e.crank(0, SOL, 9_100), BELOW_FLOOR);
    e.crank(0, SOL, 9_110).expect("allowed after the floor loosened");
    let v = e.state();
    assert_eq!(v.ref_rate[0], RATES[0], "the stored reference never moves down");
    assert_eq!(decayed_rate(v.ref_rate[0], v.ref_time[0], e.now()), RATES[0] / 100 * 92, "a price under the loosened reference leaves it alone");
    // There is no crank too small to wind the loosening back: anything under 0.2 SOL is refused.
    expect_custom(e.crank(0, REF_MIN_LAMPORTS - 1, 9_500), TOO_SMALL);
    // A crank of at least 0.2 SOL above the loosened reference winds the loosening
    // back to the price it paid. The stored reference stays.
    e.crank(0, REF_MIN_LAMPORTS, 9_500).expect("better price, sized");
    let v = e.state();
    assert_eq!(v.ref_rate[0], RATES[0]);
    let r = decayed_rate(v.ref_rate[0], v.ref_time[0], e.now());
    assert!(r <= RATES[0] / 100 * 95 && r >= RATES[0] / 10_000 * 9_498, "loosened reference is now the price paid (within a basis point): {r}");
    expect_custom(e.crank(0, SOL, 9_390), BELOW_FLOOR);
    e.crank(0, SOL, 9_410).expect("1% under the price last paid");
    // At market or better: all loosening is gone.
    e.crank(0, SOL, 10_000).expect("market");
    let v = e.state();
    assert_eq!((v.ref_rate[0], v.ref_time[0]), (RATES[0], e.now()));
    expect_custom(e.crank(0, SOL, 9_890), BELOW_FLOOR);

    // Left alone: 10% after 20 hours, then 2% a day up to the cap. Worst price a crank may pay:
    for hours in [20i64, 44, 20 + 3 * 24, 20 + 10 * 24, 20 + 400 * 24] {
        let floor_bps = (10_000 - lost_bps_after(hours)) * 99 / 100;
        let mut c = e.svm.get_sysvar::<solana_clock::Clock>();
        c.unix_timestamp = e.state().ref_time[0] + hours * 3600;
        e.svm.set_sysvar(&c);
        let v = e.state();
        assert_eq!(floor_of(decayed_rate(v.ref_rate[0], v.ref_time[0], e.now())), RATES[0] / 10_000 * floor_bps, "after {hours} h");
        expect_custom(e.crank(0, MIN_LEG_LAMPORTS, floor_bps - 5), BELOW_FLOOR);
        e.crank(0, MIN_LEG_LAMPORTS, floor_bps + 1).expect("at the floor");
    }
    // It never loosens past the cap, however long it is left.
    e.wait(50 * 365 * 86_400);
    let v = e.state();
    assert_eq!(decayed_rate(v.ref_rate[0], v.ref_time[0], e.now()), RATES[0] / 10_000 * (10_000 - MAX_TOTAL_DECAY_BPS));
    assert_eq!(decayed_rate(v.ref_rate[0], v.ref_time[0], i64::MAX), RATES[0] / 10_000 * (10_000 - MAX_TOTAL_DECAY_BPS));
    let worst = WORST_FLOOR_BPS;
    expect_custom(e.crank(0, MIN_LEG_LAMPORTS, worst - 5), BELOW_FLOOR);
    e.crank(0, MIN_LEG_LAMPORTS, worst + 1).expect("the worst price there can ever be");
}

#[test]
fn the_reference_rises_half_a_percent_an_hour_at_most_and_only_by_sized_cranks() {
    let mut e = env();
    e.deposit(50 * SOL);
    // Small cranks at three times the price are refused outright (review finding M-2).
    expect_custom(e.crank(3, REF_MIN_LAMPORTS / 20, 30_000), TOO_SMALL);
    expect_custom(e.crank(3, REF_MIN_LAMPORTS - 1, 30_000), TOO_SMALL);
    assert_eq!(e.state().ref_rate[3], RATES[3]);
    e.crank(3, SOL, 10_000).expect("the honest price still passes");
    // No step in the first hour after the vault is set up, even for a sized crank.
    e.crank(3, REF_MIN_LAMPORTS, 30_000).expect("sized gift, too early");
    assert_eq!(e.state().ref_rate[3], RATES[3]);
    e.wait(3600);
    // A sized crank at a gift of a price: one step of 0.5%.
    e.crank(3, REF_MIN_LAMPORTS, 30_000).expect("sized gift");
    assert_eq!(e.state().ref_rate[3], RATES[3] / 1000 * 1005);
    // No second step inside the hour, whatever is paid.
    e.crank(3, SOL, 30_000).expect("another gift");
    assert_eq!(e.state().ref_rate[3], RATES[3] / 1000 * 1005);
    // The honest price still passes: one step is inside the 1% tolerance.
    e.crank(3, SOL, 10_000).expect("honest price after one step");
    // An hour later the next step is possible.
    e.wait(3600);
    e.crank(3, REF_MIN_LAMPORTS, 30_000).expect("second step");
    assert_eq!(e.state().ref_rate[3], RATES[3] / 1000 * 1005 / 1000 * 1005);
    // Pumped for a whole day (24 steps, the most there can be) the reference is 12.7%
    // up and honest cranks wait. They pass again once the loosening has caught up.
    for _ in 0..22 {
        e.deposit(SOL);
        e.wait(3600);
        e.crank(3, REF_MIN_LAMPORTS, 30_000).expect("pump");
    }
    let pumped = e.state().ref_rate[3];
    assert!(pumped > RATES[3] / 1000 * 1127 && pumped < RATES[3] / 1000 * 1128);
    expect_custom(e.crank(3, SOL, 10_000), BELOW_FLOOR);
    e.wait(24 * 3600);
    expect_custom(e.crank(3, SOL, 10_000), BELOW_FLOOR);
    e.wait(16 * 3600);
    // 12.7% up is inside what the loosening can cover while the cap is above about 12.2%.
    if WORST_FLOOR_BPS * 1128 / 1000 < 10_000 {
        e.crank(3, SOL, 10_000).expect("honest price 40 hours after the pump stopped");
    } else {
        e.wait(10 * 365 * 86_400);
        expect_custom(e.crank(3, SOL, 10_000), BELOW_FLOOR);
    }
}

#[test]
fn crank_only_calls_the_whitelisted_swap_program() {
    let mut e = env();
    e.deposit(5 * SOL);
    let out = e.out_at(0, SOL, 10_000);
    let (ops, accts) = e.swap_ops(0, SOL, out);
    let stranger = Keypair::new();
    e.svm.airdrop(&stranger.pubkey(), SOL).unwrap();
    let ix = e.crank_ix_with(&stranger.pubkey(), 0, SOL, out, ops, accts, TOK, e.vaults, e.wsol_vault);
    expect_custom(send(&mut e.svm, &[ix], &[&stranger]), BAD_SWAP_PROGRAM);
}

#[test]
fn crank_refuses_token_accounts_that_are_not_the_vaults() {
    let mut e = env();
    e.deposit(5 * SOL);
    let out = e.out_at(0, SOL, 10_000);
    let stranger = Keypair::new();
    e.svm.airdrop(&stranger.pubkey(), SOL).unwrap();
    let mine = create_ata(&mut e.svm, &stranger, &stranger.pubkey(), &e.mints[0], &T22);
    let (ops, accts) = e.swap_ops(0, SOL, out);
    let mut vaults = e.vaults;
    vaults[0] = mine;
    let ix = e.crank_ix_with(&stranger.pubkey(), 0, SOL, out, ops.clone(), accts.clone(), mock_swap::id(), vaults, e.wsol_vault);
    expect_custom(send(&mut e.svm, &[ix], &[&stranger]), BAD_VAULT);
    let my_wsol = create_ata(&mut e.svm, &stranger, &stranger.pubkey(), &WSOL_MINT, &TOK);
    let ix = e.crank_ix_with(&stranger.pubkey(), 0, SOL, out, ops, accts, mock_swap::id(), e.vaults, my_wsol);
    expect_custom(send(&mut e.svm, &[ix], &[&stranger]), BAD_VAULT);
}

#[test]
fn bought_tokens_must_land_in_the_vault() {
    let mut e = env();
    e.deposit(5 * SOL);
    let out = e.out_at(0, SOL, 10_000);
    let stranger = Keypair::new();
    e.svm.airdrop(&stranger.pubkey(), SOL).unwrap();
    let mine = create_ata(&mut e.svm, &stranger, &stranger.pubkey(), &e.mints[0], &T22);
    let (ops, mut accts) = e.swap_ops(0, SOL, out);
    accts[5] = AccountMeta::new(mine, false);
    let ix = e.crank_ix(&stranger.pubkey(), 0, SOL, 0, ops, accts);
    expect_custom(send(&mut e.svm, &[ix], &[&stranger]), MIN_OUT);
    assert_eq!(e.pending(), 5 * SOL, "nothing left the vault");
}

#[test]
fn the_swap_must_spend_exactly_the_wrapped_amount() {
    let mut e = env();
    e.deposit(5 * SOL);
    let out = e.out_at(0, SOL, 10_000);
    let (_, accts) = e.swap_ops(0, SOL, out);
    expect_custom(e.crank_ops(0, SOL, out, vec![Op::Take(SOL - 1), Op::Give(out)], accts), WRONG_SPEND);
    // Wrapped SOL that someone parked in the vault's account earlier cannot be taken either.
    let ix = solana_system_interface::instruction::transfer(&e.admin.pubkey(), &e.wsol_vault, 7 * SOL);
    let sync = spl_token_interface::instruction::sync_native(&TOK, &e.wsol_vault).unwrap();
    let admin = e.admin.insecure_clone();
    send(&mut e.svm, &[ix, sync], &[&admin]).expect("park wsol");
    let (_, accts) = e.swap_ops(0, SOL, out);
    expect_custom(e.crank_ops(0, SOL, out, vec![Op::Take(SOL + 1), Op::Give(out)], accts), WRONG_SPEND);
    e.crank(0, SOL, 10_000).expect("honest crank still works");
    assert_eq!(balance(&e.svm, &e.wsol_vault), 7 * SOL);
}

#[test]
fn a_swap_cannot_take_tokens_from_another_leg() {
    let mut e = env();
    e.deposit(10 * SOL);
    e.crank(1, SOL, 10_000).expect("fill leg 1");
    let out = e.out_at(0, SOL, 10_000);
    let (mut ops, mut accts) = e.swap_ops(0, SOL, out);
    ops.push(Op::Take(5));
    accts.push(AccountMeta::new_readonly(e.mints[1], false));
    accts.push(AccountMeta::new(e.vaults[1], false));
    accts.push(AccountMeta::new(e.pool_legs[1], false));
    expect_custom(e.crank_ops(0, SOL, out, ops, accts), VAULT_TAMPERED);
}

#[test]
fn a_swap_cannot_leave_a_delegate_owner_or_close_authority_behind() {
    for (op, on_wsol) in [
        (Op::Approve(u64::MAX), false),
        (Op::Approve(u64::MAX), true),
        (Op::SetOwner, true),
        (Op::SetClose, false),
        (Op::SetClose, true),
    ] {
        let mut e = env();
        e.deposit(10 * SOL);
        let out = e.out_at(3, SOL, 10_000);
        let (mut ops, mut accts) = e.swap_ops(3, SOL, out);
        ops.push(op);
        // Leg 3 is the legacy-program leg, where an owner change is possible at all.
        accts.push(AccountMeta::new(if on_wsol { e.wsol_vault } else { e.vaults[3] }, false));
        if matches!(op, Op::Approve(_)) {
            accts.push(AccountMeta::new_readonly(e.pool, false));
        }
        expect_custom(e.crank_ops(3, SOL, out, ops, accts), VAULT_TAMPERED);
    }
    let mut e = env();
    e.deposit(10 * SOL);
    let out = e.out_at(3, SOL, 10_000);
    let (mut ops, mut accts) = e.swap_ops(3, SOL, out);
    ops.push(Op::SetOwner);
    accts.push(AccountMeta::new(e.vaults[3], false));
    expect_custom(e.crank_ops(3, SOL, out, ops, accts), VAULT_TAMPERED);
}

// -------------------------------------------------------------------- redeem

#[test]
fn redeem_pays_the_holders_share_of_every_token_and_unswapped_sol() {
    let mut e = env();
    e.deposit(10 * SOL);
    for leg in 0..4 {
        e.crank(leg, 2 * SOL, 10_000).expect("crank");
    }
    // Leg 4 is still 2 SOL of unswapped money. A holder with 40% of the supply leaves.
    let amount = SUPPLY / 5 * 2;
    let h = e.holder(amount);
    let held: Vec<u64> = (0..LEGS).map(|i| balance(&e.svm, &e.vaults[i])).collect();
    let sol_before = lamports(&e.svm, &h.0.pubkey());
    e.redeem(&h, amount, 0).expect("redeem");
    for i in 0..LEGS {
        let want = (held[i] as u128 * 2 / 5) as u64;
        assert_eq!(balance(&e.svm, &h.2[i]), want, "leg {i}");
        assert_eq!(balance(&e.svm, &e.vaults[i]), held[i] - want);
    }
    assert_eq!(balance(&e.svm, &h.2[4]), 0);
    assert_eq!(lamports(&e.svm, &h.0.pubkey()) - sol_before, 2 * SOL / 5 * 2);
    assert_eq!(e.pending(), 2 * SOL - 2 * SOL / 5 * 2);
    assert_eq!(e.state().owed[..5], [0, 0, 0, 0, 2 * SOL - 2 * SOL / 5 * 2]);
    assert_eq!(supply(&e.svm, &e.sharp.pubkey()), SUPPLY - amount);
    assert_eq!(balance(&e.svm, &h.1), 0);
    // The rest of the SOL can still be cranked for those who stayed.
    let left = e.state().owed[4];
    e.crank(4, left, 10_000).expect("crank the remainder");
    assert_eq!(e.pending(), 0);
}

#[test]
fn two_holders_redeeming_in_turn_each_get_their_share() {
    let mut e = env();
    e.deposit(10 * SOL);
    for leg in 0..LEGS {
        e.crank(leg, 2 * SOL, 10_000).expect("crank");
    }
    let a = e.holder(SUPPLY / 4);
    let b = e.holder(SUPPLY / 4);
    let held0 = balance(&e.svm, &e.vaults[0]);
    e.redeem(&a, SUPPLY / 4, 0).expect("a");
    e.redeem(&b, SUPPLY / 4, 0).expect("b");
    assert_eq!(balance(&e.svm, &a.2[0]), held0 / 4);
    // b owned a third of what was left, which is the same quarter of the original.
    let diff = balance(&e.svm, &b.2[0]).abs_diff(held0 / 4);
    assert!(diff <= 1, "rounding only, got {diff}");
    assert!(balance(&e.svm, &e.vaults[0]) >= held0 / 2);
}

#[test]
fn redeeming_the_whole_supply_empties_the_vault() {
    let mut e = env();
    e.deposit(10 * SOL + 4);
    for leg in 0..3 {
        e.crank(leg, 2 * SOL, 10_000).expect("crank");
    }
    let h = e.holder(SUPPLY);
    e.redeem(&h, SUPPLY, 0).expect("redeem all");
    for i in 0..LEGS {
        assert_eq!(balance(&e.svm, &e.vaults[i]), 0);
    }
    assert_eq!(e.pending(), 0);
    assert_eq!(e.state().owed, [0; 7]);
    assert_eq!(supply(&e.svm, &e.sharp.pubkey()), 0);
}

#[test]
fn redeem_can_skip_a_leg_that_cannot_move() {
    let mut e = env();
    e.deposit(10 * SOL);
    for leg in 0..LEGS {
        e.crank(leg, 2 * SOL, 10_000).expect("crank");
    }
    let h = e.holder(SUPPLY / 2);
    let held: Vec<u64> = (0..LEGS).map(|i| balance(&e.svm, &e.vaults[i])).collect();
    // Close the holder's leg 3 account so a transfer to it must fail.
    let ix = spl_token_interface::instruction::close_account(&TOK, &h.2[3], &h.0.pubkey(), &h.0.pubkey(), &[]).unwrap();
    send(&mut e.svm, &[ix], &[&h.0]).expect("close");
    assert!(e.redeem(&h, SUPPLY / 2, 0).is_err(), "all five legs are required without a skip");
    e.redeem(&h, SUPPLY / 2, 1 << 3).expect("redeem skipping leg 3");
    for i in 0..LEGS {
        if i == 3 {
            assert_eq!(balance(&e.svm, &e.vaults[i]), held[i], "skipped share stays in the vault");
        } else {
            assert_eq!(balance(&e.svm, &h.2[i]), held[i] / 2);
        }
    }
}

#[test]
fn redeem_refuses_wrong_accounts_and_zero() {
    let mut e = env();
    e.deposit(10 * SOL);
    e.crank(0, 2 * SOL, 10_000).expect("crank");
    let h = e.holder(SUPPLY / 10);
    expect_custom(e.redeem(&h, 0, 0), ZERO_AMOUNT);
    // Someone else's token account in place of the vault's.
    let mut ix = e.redeem_ix(&h.0.pubkey(), &h.1, &h.2, 1_000_000, 0);
    ix.accounts[5 + 2].pubkey = e.pool_legs[0];
    let admin = e.admin.insecure_clone();
    expect_custom(send(&mut e.svm, &[ix], &[&admin, &h.0]), BAD_VAULT);
    // A wrong mint.
    let mut ix = e.redeem_ix(&h.0.pubkey(), &h.1, &h.2, 1_000_000, 0);
    ix.accounts[5].pubkey = e.mints[1];
    expect_custom(send(&mut e.svm, &[ix], &[&admin, &h.0]), BAD_MINT);
    // Too few accounts.
    let mut ix = e.redeem_ix(&h.0.pubkey(), &h.1, &h.2, 1_000_000, 0);
    ix.accounts.truncate(5 + 14);
    expect_custom(send(&mut e.svm, &[ix], &[&admin, &h.0]), BAD_ACCOUNTS);
    // Burning more than you hold fails in the token program.
    assert!(e.redeem(&h, SUPPLY / 10 + 1, 0).is_err());
    // Nobody can redeem with SHARP they do not sign for.
    let other = e.holder(SUPPLY / 10);
    let ix = e.redeem_ix(&h.0.pubkey(), &other.1, &h.2, 1_000_000, 0);
    assert!(send(&mut e.svm, &[ix], &[&admin, &h.0]).is_err());
}

#[test]
fn the_program_has_exactly_five_instructions_and_no_withdraw() {
    // Guard against a later edit quietly adding an admin path: the instruction module
    // is exhaustively matched here, so a new instruction breaks this test's build.
    fn name(i: u8) -> &'static str {
        match i {
            0 => std::any::type_name::<sharp_vault::instruction::Initialize>(),
            1 => std::any::type_name::<sharp_vault::instruction::Crank>(),
            3 => std::any::type_name::<sharp_vault::instruction::LpAdd>(),
            4 => std::any::type_name::<sharp_vault::instruction::ClaimLpFees>(),
            _ => std::any::type_name::<sharp_vault::instruction::Redeem>(),
        }
    }
    let src = include_str!("../src/lib.rs");
    let count = src.matches("    pub fn ").filter(|_| true).count();
    let handlers = src.split("pub mod sharp_vault").nth(1).unwrap().split("\n}\n").next().unwrap();
    assert_eq!(handlers.matches("\n    pub fn ").count(), 5, "initialize, crank, lp_add, claim_lp_fees, redeem only ({count})");
    assert!(name(0).ends_with("Initialize") && name(1).ends_with("Crank") && name(2).ends_with("Redeem"));
    assert!(name(3).ends_with("LpAdd") && name(4).ends_with("ClaimLpFees"));
    // The lp address signs for the pool program and one token close, never for a swap.
    assert_eq!(src.matches("LP_SEED, sharp_mint.as_ref(), &[lp_bump]").count(), 2);
    assert_eq!(src.matches("invoke_signed(").count(), 5, "swap and redeem transfer (vault), add, lock, claim (lp)");
}

// -------------------------------------------------------------- buy and burn

struct BurnAccts {
    vault_sharp: Pubkey,
    pool_sharp: Pubkey,
}

fn burn_setup(e: &mut Env) -> BurnAccts {
    let sharp = e.sharp.pubkey();
    let admin = e.admin.insecure_clone();
    let vault_sharp = create_ata(&mut e.svm, &admin, &e.vault, &sharp, &TOK);
    let pool_sharp = create_ata(&mut e.svm, &admin, &e.pool, &sharp, &TOK);
    let from = ata(&admin.pubkey(), &sharp, &TOK);
    let ix = spl_token_interface::instruction::transfer(&TOK, &from, &pool_sharp, &admin.pubkey(), &[], SUPPLY / 2).unwrap();
    send(&mut e.svm, &[ix], &[&admin]).expect("fund pool with SHARP");
    BurnAccts { vault_sharp, pool_sharp }
}

/// Crank the burn slot: swap `amount_in` lamports for `out` SHARP into the vault.
fn burn_crank(e: &mut Env, b: &BurnAccts, amount_in: u64, out: u64, min_out: u64, to: Pubkey) -> TxResult {
    let stranger = Keypair::new();
    e.svm.airdrop(&stranger.pubkey(), SOL).unwrap();
    let mut metas = sharp_vault::accounts::Crank {
        cranker: stranger.pubkey(),
        vault: e.vault,
        wsol_vault: e.wsol_vault,
        token_program: TOK,
        swap_program: mock_swap::id(),
        system_program: Pubkey::default(),
    }
    .to_account_metas(None);
    metas.extend(e.vaults.iter().map(|v| AccountMeta::new(*v, false)));
    metas.push(AccountMeta::new(b.vault_sharp, false));
    metas.push(AccountMeta::new(e.sharp.pubkey(), false));
    metas.push(AccountMeta::new_readonly(e.state().pool, false));
    metas.push(AccountMeta::new_readonly(e.vault, false));
    metas.push(AccountMeta::new_readonly(e.pool, false));
    metas.push(AccountMeta::new_readonly(TOK, false));
    metas.extend([
        AccountMeta::new_readonly(WSOL_MINT, false),
        AccountMeta::new(e.wsol_vault, false),
        AccountMeta::new(e.pool_wsol, false),
        AccountMeta::new_readonly(e.sharp.pubkey(), false),
        AccountMeta::new(b.pool_sharp, false),
        AccountMeta::new(to, false),
    ]);
    let swap_data = mock_swap::instruction::Run { ops: vec![Op::Take(amount_in), Op::Give(out)] }.data();
    let ix = Instruction::new_with_bytes(
        sharp_vault::id(),
        &sharp_vault::instruction::Crank { leg: 5, amount_in, min_out, swap_data }.data(),
        metas,
    );
    send(&mut e.svm, &[ix], &[&stranger])
}

#[test]
fn burn_bps_is_fixed_at_initialize_and_capped() {
    let (mut svm, admin) = base();
    let (mints, _) = make_mints(&mut svm, &admin);
    let sharp = make_sharp(&mut svm, &admin, true);
    let ix = initialize_ix_burn(&admin.pubkey(), &sharp.pubkey(), RATES, &mints, 5_001);
    expect_custom(send(&mut svm, &[ix], &[&admin, &sharp]), BAD_BURN_BPS);
    assert_eq!(env_burn(5_000).state().burn_bps, 5_000);
}

#[test]
fn with_burn_off_nothing_is_set_aside_and_the_burn_slot_cannot_run() {
    let mut e = env_burn(0);
    let b = burn_setup(&mut e);
    e.set_amm(RATE_SCALE * 50, DEPTH);
    e.deposit(10 * SOL);
    e.crank(0, SOL, 10_000).expect("crank");
    let v = e.state();
    assert_eq!(v.owed, [SOL, 2 * SOL, 2 * SOL, 2 * SOL, 2 * SOL, 0, 0]);
    expect_custom(burn_crank(&mut e, &b, SOL, 50 * SOL, 0, b.vault_sharp), NOT_OWED);
    assert_eq!(supply(&e.svm, &e.sharp.pubkey()), SUPPLY);
    assert_eq!(e.state().burned, 0);
}

#[test]
fn with_burn_at_20_percent_sol_is_split_and_sharp_is_bought_and_burned() {
    let mut e = env_burn(2_000);
    let b = burn_setup(&mut e);
    let rate = e.set_amm(RATE_SCALE * 50, DEPTH);
    e.deposit(10 * SOL);
    e.crank(0, SOL, 10_000).expect("crank a leg");
    let leg = 8 * SOL / 5;
    assert_eq!(e.state().owed, [leg - SOL, leg, leg, leg, leg, 2 * SOL, 0]);
    // Someone left SHARP in the vault's account: it is burned along with the purchase.
    let from = ata(&e.admin.pubkey(), &e.sharp.pubkey(), &TOK);
    let ix = spl_token_interface::instruction::transfer(&TOK, &from, &b.vault_sharp, &e.admin.pubkey(), &[], 777).unwrap();
    let admin = e.admin.insecure_clone();
    send(&mut e.svm, &[ix], &[&admin]).expect("donate");
    let out = (rate * SOL as u128 / RATE_SCALE) as u64; // the pool's own price: about 50 per lamport
    burn_crank(&mut e, &b, SOL, out, out, b.vault_sharp).expect("buy and burn");
    assert_eq!(supply(&e.svm, &e.sharp.pubkey()), SUPPLY - out - 777);
    assert_eq!(balance(&e.svm, &b.vault_sharp), 0);
    let v = e.state();
    assert_eq!(v.burned, out + 777);
    assert_eq!(v.owed[5], SOL);
    assert_eq!(balance(&e.svm, &e.pool_wsol), 2 * SOL);
    // The two pool slots share a cooldown of 150 slots.
    expect_custom(burn_crank(&mut e, &b, SOL, out, out, b.vault_sharp), TOO_SOON);
    e.skip_slots(POOL_COOLDOWN_SLOTS - 1);
    expect_custom(burn_crank(&mut e, &b, SOL, out, out, b.vault_sharp), TOO_SOON);
    e.skip_slots(1);
    // The floor is the pool's price less 1.5%.
    expect_custom(burn_crank(&mut e, &b, SOL, out / 10_000 * 9_849, 0, b.vault_sharp), BELOW_FLOOR);
    expect_custom(burn_crank(&mut e, &b, SOL, out, out + 1, b.vault_sharp), MIN_OUT);
    expect_custom(burn_crank(&mut e, &b, SOL + 1, out, 0, b.vault_sharp), NOT_OWED);
    expect_custom(burn_crank(&mut e, &b, MIN_POOL_LAMPORTS - 1, out, 0, b.vault_sharp), TOO_SMALL);
    let stranger_acct = ata(&e.admin.pubkey(), &e.sharp.pubkey(), &TOK);
    expect_custom(burn_crank(&mut e, &b, SOL, out, 0, stranger_acct), MIN_OUT);
    let low = out / 10_000 * 9_851;
    burn_crank(&mut e, &b, SOL, low, low, b.vault_sharp).expect("second burn, just above the floor");
    assert_eq!(e.state().burned, out + low + 777);
    assert_eq!(e.state().owed[5], 0);
}

#[test]
fn the_pool_slots_follow_the_pool_price_at_once_and_have_a_size_cap() {
    let mut e = env_burn(2_000);
    let b = burn_setup(&mut e);
    let rate = e.set_amm(RATE_SCALE * 50, DEPTH);
    e.deposit(100 * SOL); // 20 SOL for the burn slot
    let out_at = |rate: u128, lamports: u64| (rate * lamports as u128 / RATE_SCALE) as u64;
    // At most 0.25% of the pool's SOL: 2.5 SOL here.
    let cap = DEPTH / 400;
    expect_custom(burn_crank(&mut e, &b, cap + SOL / 100, out_at(rate, cap + SOL / 100), 0, b.vault_sharp), TOO_BIG);
    burn_crank(&mut e, &b, cap - SOL / 100, out_at(rate, cap - SOL / 100), 0, b.vault_sharp).expect("under the cap");
    // SHARP halves against SOL (the pool now pays 100 per lamport). The old price is
    // refused at once: no waiting, no stale reference (review finding H-1b).
    e.cooldown();
    let rate2 = e.set_amm(RATE_SCALE * 100, DEPTH);
    expect_custom(burn_crank(&mut e, &b, 2 * SOL, out_at(rate, 2 * SOL), 0, b.vault_sharp), BELOW_FLOOR);
    expect_custom(burn_crank(&mut e, &b, 2 * SOL, out_at(rate2, 2 * SOL) / 1000 * 984, 0, b.vault_sharp), BELOW_FLOOR);
    burn_crank(&mut e, &b, 2 * SOL, out_at(rate2, 2 * SOL) / 1000 * 986, 0, b.vault_sharp).expect("1.4% under the pool price");
    // SHARP triples (a launch pump): the slot cranks straight away at the new price.
    e.cooldown();
    let rate3 = e.set_amm(RATE_SCALE * 100 / 3, DEPTH);
    burn_crank(&mut e, &b, 2 * SOL, out_at(rate3, 2 * SOL), 0, b.vault_sharp).expect("no stall after a pump");
    // However long nobody cranks, the floor does not loosen.
    e.wait(400 * 3600);
    e.cooldown();
    expect_custom(burn_crank(&mut e, &b, 2 * SOL, out_at(rate3, 2 * SOL) / 1000 * 984, 0, b.vault_sharp), BELOW_FLOOR);
    // A shallow pool takes small cranks only.
    e.set_amm(RATE_SCALE * 100 / 3, 10 * SOL);
    expect_custom(burn_crank(&mut e, &b, SOL / 10, out_at(rate3, SOL / 10), 0, b.vault_sharp), TOO_BIG);
    burn_crank(&mut e, &b, SOL / 50, out_at(rate3, SOL / 50), 0, b.vault_sharp).expect("0.2% of a 10 SOL pool");
    // The pool account must be the vault's own pool, owned by the pool program.
    e.cooldown();
    let amm = e.state().pool;
    let mut acc = e.svm.get_account(&amm).unwrap();
    acc.owner = TOK;
    e.svm.set_account(amm, acc).unwrap();
    expect_custom(burn_crank(&mut e, &b, SOL / 50, out_at(rate3, SOL / 50), 0, b.vault_sharp), BAD_POSITION);
}

#[test]
fn burns_raise_what_each_remaining_token_redeems() {
    let mut e = env_burn(2_000);
    let b = burn_setup(&mut e);
    e.set_amm(RATE_SCALE * 50, DEPTH);
    e.deposit(10 * SOL);
    for leg in 0..LEGS {
        e.crank(leg, 8 * SOL / 5, 10_000).expect("crank");
    }
    let out = SUPPLY / 4; // burn a quarter of the supply at a generous rate
    burn_crank(&mut e, &b, 2 * SOL, out, out, b.vault_sharp).expect("burn");
    let live = supply(&e.svm, &e.sharp.pubkey());
    assert_eq!(live, SUPPLY - out);
    let held = balance(&e.svm, &e.vaults[0]);
    let amount = SUPPLY / 10;
    let h = e.holder(amount);
    e.redeem(&h, amount, 0).expect("redeem");
    let got = balance(&e.svm, &h.2[0]);
    assert_eq!(got, (held as u128 * amount as u128 / live as u128) as u64, "share of the live supply");
    assert!(got > held / 10, "more than a tenth, because a quarter of the supply is gone");
}

// ------------------------------------------------------------ redeem haircut

#[test]
fn redeem_fee_is_fixed_at_initialize_and_capped() {
    let (mut svm, admin) = base();
    let (mints, _) = make_mints(&mut svm, &admin);
    let sharp = make_sharp(&mut svm, &admin, true);
    let ix = initialize_ix_full(&admin.pubkey(), &sharp.pubkey(), RATES, &mints, 0, 301);
    expect_custom(send(&mut svm, &[ix], &[&admin, &sharp]), BAD_REDEEM_FEE);
    assert_eq!(env_full(0, 300).state().redeem_fee_bps, 300);
    assert_eq!(env_full(0, 0).state().redeem_fee_bps, 0);
}

#[test]
fn a_haircut_of_150_bps_stays_in_the_vault_for_those_who_remain() {
    let mut e = env_full(0, 150);
    e.deposit(10 * SOL);
    for leg in 0..4 {
        e.crank(leg, 2 * SOL, 10_000).expect("crank");
    }
    let amount = SUPPLY / 5 * 2;
    let h = e.holder(amount);
    let held: Vec<u64> = (0..LEGS).map(|i| balance(&e.svm, &e.vaults[i])).collect();
    let sol_before = lamports(&e.svm, &h.0.pubkey());
    let vault_sol = e.pending();
    e.redeem(&h, amount, 0).expect("redeem");
    for i in 0..4 {
        let share = (held[i] as u128 * 2 / 5) as u64;
        let want = (share as u128 * 9_850 / 10_000) as u64;
        assert_eq!(balance(&e.svm, &h.2[i]), want, "leg {i}");
        assert_eq!(balance(&e.svm, &e.vaults[i]), held[i] - want, "the haircut stayed in the vault");
        assert!(want < share);
    }
    let sol_share = vault_sol / 5 * 2;
    let sol_want = (sol_share as u128 * 9_850 / 10_000) as u64;
    assert_eq!(lamports(&e.svm, &h.0.pubkey()) - sol_before, sol_want);
    assert_eq!(e.pending(), vault_sol - sol_want);
    // What is set aside per slot never exceeds the SOL that is there, and the SOL the
    // haircut kept is split again on the next crank.
    let v = e.state();
    assert!(v.owed.iter().sum::<u64>() <= e.pending());
    let left = v.owed[4];
    e.crank(4, left, 10_000).expect("crank what is owed");
    assert!(e.state().owed.iter().sum::<u64>() <= e.pending());
    assert!(e.state().owed[0] > 0, "kept SOL was re-split across the legs");
}

#[test]
fn the_last_holder_out_pays_no_haircut() {
    let mut e = env_full(0, 150);
    e.deposit(10 * SOL + 4);
    for leg in 0..3 {
        e.crank(leg, 2 * SOL, 10_000).expect("crank");
    }
    let a = e.holder(SUPPLY / 2);
    e.redeem(&a, SUPPLY / 2, 0).expect("first half, with haircut");
    let rest = supply(&e.svm, &e.sharp.pubkey());
    let b = e.holder(rest);
    e.redeem(&b, rest, 0).expect("everything that is left");
    for i in 0..LEGS {
        assert_eq!(balance(&e.svm, &e.vaults[i]), 0);
    }
    assert_eq!(e.pending(), 0);
    assert_eq!(supply(&e.svm, &e.sharp.pubkey()), 0);
    // The second holder got more of leg 0 than the first: the haircut went to them.
    assert!(balance(&e.svm, &b.2[0]) > balance(&e.svm, &a.2[0]));
}

// ------------------------------------------------------------ liquidity slot

const THIRD: u16 = 3_333;

struct LpAccts {
    lp: Pubkey,
    lp_sharp: Pubkey,
    lp_wsol: Pubkey,
    pool_sharp: Pubkey,
}

fn lp_setup(e: &mut Env) -> LpAccts {
    let sharp = e.sharp.pubkey();
    let admin = e.admin.insecure_clone();
    let lp = Pubkey::find_program_address(&[b"lp", sharp.as_ref()], &sharp_vault::id()).0;
    assert_eq!(e.state().lp, lp);
    let lp_sharp = create_ata(&mut e.svm, &admin, &lp, &sharp, &TOK);
    let lp_wsol = create_ata(&mut e.svm, &admin, &lp, &WSOL_MINT, &TOK);
    let pool_sharp = create_ata(&mut e.svm, &admin, &e.pool, &sharp, &TOK);
    let from = ata(&admin.pubkey(), &sharp, &TOK);
    let ix = spl_token_interface::instruction::transfer(&TOK, &from, &pool_sharp, &admin.pubkey(), &[], SUPPLY / 2).unwrap();
    send(&mut e.svm, &[ix], &[&admin]).expect("fund pool with SHARP");
    LpAccts { lp, lp_sharp, lp_wsol, pool_sharp }
}

/// Crank the liquidity slot: swap `amount_in` lamports for `out` SHARP delivered to `to`.
/// `fixed` are the two accounts passed as the lp address's SHARP and wrapped SOL accounts.
fn lp_crank(e: &mut Env, l: &LpAccts, amount_in: u64, out: u64, min_out: u64, to: Pubkey, fixed: [Pubkey; 2]) -> TxResult {
    let stranger = Keypair::new();
    e.svm.airdrop(&stranger.pubkey(), SOL).unwrap();
    let mut metas = sharp_vault::accounts::Crank {
        cranker: stranger.pubkey(),
        vault: e.vault,
        wsol_vault: e.wsol_vault,
        token_program: TOK,
        swap_program: mock_swap::id(),
        system_program: Pubkey::default(),
    }
    .to_account_metas(None);
    metas.extend(e.vaults.iter().map(|v| AccountMeta::new(*v, false)));
    metas.push(AccountMeta::new_readonly(ata(&e.vault, &e.sharp.pubkey(), &TOK), false));
    metas.push(AccountMeta::new(fixed[0], false));
    metas.push(AccountMeta::new(fixed[1], false));
    metas.push(AccountMeta::new_readonly(e.state().pool, false));
    metas.push(AccountMeta::new_readonly(e.vault, false));
    metas.push(AccountMeta::new_readonly(e.pool, false));
    metas.push(AccountMeta::new_readonly(TOK, false));
    metas.extend([
        AccountMeta::new_readonly(WSOL_MINT, false),
        AccountMeta::new(e.wsol_vault, false),
        AccountMeta::new(e.pool_wsol, false),
        AccountMeta::new_readonly(e.sharp.pubkey(), false),
        AccountMeta::new(l.pool_sharp, false),
        AccountMeta::new(to, false),
    ]);
    let swap_data = mock_swap::instruction::Run { ops: vec![Op::Take(amount_in), Op::Give(out)] }.data();
    let ix = Instruction::new_with_bytes(
        sharp_vault::id(),
        &sharp_vault::instruction::Crank { leg: 6, amount_in, min_out, swap_data }.data(),
        metas,
    );
    send(&mut e.svm, &[ix], &[&stranger])
}

#[test]
fn lp_bps_is_fixed_at_initialize_and_capped() {
    let (mut svm, admin) = base();
    let (mints, _) = make_mints(&mut svm, &admin);
    let sharp = make_sharp(&mut svm, &admin, true);
    let a = admin.pubkey();
    let ix = initialize_ix_lp(&a, &sharp.pubkey(), RATES, &mints, 0, 5_001, 0);
    expect_custom(send(&mut svm, &[ix], &[&admin, &sharp]), BAD_LP_BPS);
    let ix = initialize_ix_lp(&a, &sharp.pubkey(), RATES, &mints, 3_500, 3_501, 0);
    expect_custom(send(&mut svm, &[ix], &[&admin, &sharp]), BAD_LP_BPS);
    let ix = initialize_ix_lp(&a, &sharp.pubkey(), RATES, &mints, 5_001, 0, 0);
    expect_custom(send(&mut svm, &[ix], &[&admin, &sharp]), BAD_BURN_BPS);
    let v = env_lp(3_500, 3_500, 0).state();
    assert_eq!((v.burn_bps, v.lp_bps), (3_500, 3_500));
    let v = env_lp(5_000, 2_000, 0).state();
    assert_eq!((v.burn_bps, v.lp_bps), (5_000, 2_000));
}

#[test]
fn thirds_split_burn_liquidity_and_five_stocks() {
    let mut e = env_lp(THIRD, THIRD, 0);
    e.deposit(9 * SOL);
    e.crank(0, SOL / 2, 10_000).expect("crank a leg");
    let third = 9 * SOL / 10_000 * 3_333; // 2.9997 SOL
    let leg = (9 * SOL - 2 * third) / 5; // 0.60012 SOL
    assert_eq!((third, leg), (2_999_700_000, 600_120_000));
    assert_eq!(e.state().owed, [leg - SOL / 2, leg, leg, leg, leg, third, third]);
    assert_eq!(e.state().owed.iter().sum::<u64>() + SOL / 2, 9 * SOL);
    // A later deposit is split the same way on top.
    e.deposit(SOL);
    e.crank(1, SOL / 2, 10_000).expect("crank another leg");
    let (t2, l2) = (333_300_000, (SOL - 666_600_000) / 5);
    assert_eq!(e.state().owed, [leg - SOL / 2 + l2, leg + l2 - SOL / 2, leg + l2, leg + l2, leg + l2, third + t2, third + t2]);
}

#[test]
fn with_lp_off_the_liquidity_slot_cannot_run() {
    let mut e = env_lp(2_000, 0, 0);
    let l = lp_setup(&mut e);
    e.set_amm(RATE_SCALE * 50, DEPTH);
    e.deposit(10 * SOL);
    e.crank(0, SOL, 10_000).expect("crank");
    assert_eq!(e.state().owed[6], 0);
    expect_custom(lp_crank(&mut e, &l, SOL, 50 * SOL, 0, l.lp_sharp, [l.lp_sharp, l.lp_wsol]), NOT_OWED);
}

#[test]
fn liquidity_slot_buys_sharp_for_the_lp_address_and_wraps_the_matching_sol() {
    let mut e = env_lp(2_000, 2_000, 0);
    let l = lp_setup(&mut e);
    let b_vault_sharp = create_ata(&mut e.svm, &e.admin.insecure_clone(), &e.vault, &e.sharp.pubkey(), &TOK);
    e.deposit(10 * SOL);
    e.crank(0, SOL, 10_000).expect("crank a leg");
    assert_eq!(e.state().owed[6], 2 * SOL);
    let ok = [l.lp_sharp, l.lp_wsol];
    let amount = SOL / 2;
    let rate = e.set_amm(RATE_SCALE * 50, DEPTH);
    let out = 50 * amount; // just above the pool's own price of about 50 per lamport
    assert!(rate <= RATE_SCALE * 50 && rate > RATE_SCALE * 4999 / 100);

    // Guards first. More than half of the slot: refused (the other half is the pairing).
    expect_custom(lp_crank(&mut e, &l, SOL + 1, 50 * (SOL + 1), 0, l.lp_sharp, ok), NOT_OWED);
    expect_custom(lp_crank(&mut e, &l, MIN_POOL_LAMPORTS - 1, 1, 0, l.lp_sharp, ok), TOO_SMALL);
    expect_custom(lp_crank(&mut e, &l, amount, out * 98 / 100, 0, l.lp_sharp, ok), BELOW_FLOOR);
    expect_custom(lp_crank(&mut e, &l, amount, out, out + 1, l.lp_sharp, ok), MIN_OUT);
    // SHARP delivered anywhere else (the vault's own account, a stranger's) does not count.
    expect_custom(lp_crank(&mut e, &l, amount, out, 0, b_vault_sharp, ok), MIN_OUT);
    let stranger_acct = ata(&e.admin.pubkey(), &e.sharp.pubkey(), &TOK);
    expect_custom(lp_crank(&mut e, &l, amount, out, 0, stranger_acct, ok), MIN_OUT);
    // The two fixed accounts must be the lp address's own.
    expect_custom(lp_crank(&mut e, &l, amount, out, 0, b_vault_sharp, [b_vault_sharp, l.lp_wsol]), BAD_VAULT);
    let other = e.wsol_vault;
    expect_custom(lp_crank(&mut e, &l, amount, out, 0, l.lp_sharp, [l.lp_sharp, other]), BAD_VAULT);
    let other = e.pool_wsol;
    expect_custom(lp_crank(&mut e, &l, amount, out, 0, l.lp_sharp, [l.lp_sharp, other]), BAD_VAULT);

    let vault_before = lamports(&e.svm, &e.vault);
    lp_crank(&mut e, &l, amount, out, out, l.lp_sharp, ok).expect("lp crank");
    assert_eq!(balance(&e.svm, &l.lp_sharp), out);
    assert_eq!(balance(&e.svm, &l.lp_wsol), amount, "the matching SOL is wrapped for the lp address");
    assert_eq!(e.state().owed[6], 2 * SOL - 2 * amount);
    assert_eq!(vault_before - lamports(&e.svm, &e.vault), 2 * amount);
    assert_eq!(balance(&e.svm, &b_vault_sharp), 0);
    assert_eq!(supply(&e.svm, &e.sharp.pubkey()), SUPPLY, "nothing is burned by the liquidity slot");
    assert_eq!(e.state().burned, 0);

    // A second call pairs everything now waiting: 0.75 SOL worth of SHARP against the
    // 0.5 SOL already wrapped, so 0.25 more is wrapped.
    let q = SOL / 4;
    expect_custom(lp_crank(&mut e, &l, q, 50 * q, 0, l.lp_sharp, ok), TOO_SOON);
    e.cooldown();
    lp_crank(&mut e, &l, q, 50 * q, 0, l.lp_sharp, ok).expect("second lp crank");
    assert_eq!(balance(&e.svm, &l.lp_sharp), out + 50 * q);
    assert_eq!(balance(&e.svm, &l.lp_wsol), amount + q);
    assert_eq!(e.state().owed[6], SOL - 2 * q);
    // Wrapped SOL already waiting (a gift) lowers what is wrapped next time.
    let admin = e.admin.insecure_clone();
    let gift = [
        solana_system_interface::instruction::transfer(&admin.pubkey(), &l.lp_wsol, q),
        spl_token_interface::instruction::sync_native(&TOK, &l.lp_wsol).unwrap(),
    ];
    send(&mut e.svm, &gift, &[&admin]).expect("gift");
    e.cooldown();
    lp_crank(&mut e, &l, q, 50 * q, 0, l.lp_sharp, ok).expect("third lp crank");
    assert_eq!(balance(&e.svm, &l.lp_wsol), amount + 2 * q, "nothing new wrapped: the gift covered it");
    assert_eq!(e.state().owed[6], SOL - 3 * q);
}

#[test]
fn the_burn_slot_cannot_burn_what_waits_for_the_pool_and_redeem_never_pays_it() {
    let mut e = env_lp(2_000, 2_000, 0);
    let l = lp_setup(&mut e);
    let vault_sharp = create_ata(&mut e.svm, &e.admin.insecure_clone(), &e.vault, &e.sharp.pubkey(), &TOK);
    e.set_amm(RATE_SCALE * 50, DEPTH);
    e.deposit(10 * SOL);
    lp_crank(&mut e, &l, SOL, 50 * SOL, 0, l.lp_sharp, [l.lp_sharp, l.lp_wsol]).expect("lp crank");
    let (waiting_sharp, waiting_sol) = (balance(&e.svm, &l.lp_sharp), balance(&e.svm, &l.lp_wsol));
    assert_eq!((waiting_sharp, waiting_sol), (50 * SOL, SOL));

    // Burn slot with the lp account in place of the vault's SHARP account: refused.
    let b = BurnAccts { vault_sharp: l.lp_sharp, pool_sharp: l.pool_sharp };
    expect_custom(burn_crank(&mut e, &b, SOL, 50 * SOL, 0, l.lp_sharp), BAD_VAULT);
    // The real burn leaves the lp account alone.
    let b = BurnAccts { vault_sharp, pool_sharp: l.pool_sharp };
    expect_custom(burn_crank(&mut e, &b, SOL, 50 * SOL, 0, vault_sharp), TOO_SOON);
    e.cooldown();
    burn_crank(&mut e, &b, SOL, 50 * SOL, 0, vault_sharp).expect("burn");
    assert_eq!(balance(&e.svm, &l.lp_sharp), waiting_sharp);

    // Redeem a quarter of what is left: paid from the vault's SOL only.
    let left = supply(&e.svm, &e.sharp.pubkey());
    let h = e.holder(left / 4);
    let pending = e.pending();
    let before = lamports(&e.svm, &h.0.pubkey());
    e.redeem(&h, left / 4, 0).expect("redeem");
    let paid = lamports(&e.svm, &h.0.pubkey()) - before;
    assert_eq!(paid, (pending as u128 * (left / 4) as u128 / left as u128) as u64);
    assert_eq!((balance(&e.svm, &l.lp_sharp), balance(&e.svm, &l.lp_wsol)), (waiting_sharp, waiting_sol));
    assert_eq!(lamports(&e.svm, &l.lp), 0);
}

// ------------------------------------------------- review findings, re-run
// The reviewer's proofs of concept against commit e818ac1, adapted to the fixed
// program: each one now shows the attack failing, or its bounded remainder.

/// Attacker crank on `leg`: the vault gets `to_vault`, the attacker's account `to_attacker`.
fn skim_crank(e: &mut Env, attacker: &Keypair, mine: &Pubkey, leg: usize, amount_in: u64, to_vault: u64, to_attacker: u64) -> TxResult {
    let (mut ops, mut accts) = e.swap_ops(leg, amount_in, to_vault);
    if to_attacker > 0 {
        ops.push(Op::Give(to_attacker));
        accts.push(AccountMeta::new_readonly(e.mints[leg], false));
        accts.push(AccountMeta::new(e.pool_legs[leg], false));
        accts.push(AccountMeta::new(*mine, false));
    }
    let ix = e.crank_ix(&attacker.pubkey(), leg as u8, amount_in, 0, ops, accts);
    send(&mut e.svm, &[ix], &[attacker])
}

/// H-1. An attacker takes every crank of a stock leg at exactly the floor, for 200
/// hours, while the true price never moves. Before: 3%, 14.6%, 51.5%, 99.99%, and then
/// a reference of nearly zero for good. Now: 1%, 11.2%, 17.5%, then the cap (20.8% at
/// a 20% cap) and no further, the stored reference never moves, and one honest crank
/// puts the attacker back to 1%.
#[test]
fn h1_an_attacker_taking_every_crank_at_the_floor_is_bounded() {
    let mut e = env();
    let attacker = Keypair::new();
    e.svm.airdrop(&attacker.pubkey(), SOL).unwrap();
    let mine = create_ata(&mut e.svm, &attacker, &attacker.pubkey(), &e.mints[0], &T22);
    let (ref0, time0) = (e.state().ref_rate[0], e.state().ref_time[0]);
    let market = e.out_at(0, SOL, 10_000);
    let mut prev = 0u64;
    let mut shares = vec![];
    let mut hours = 0i64;
    for wait_h in [0i64, 24, 76, 100, 5_000] {
        hours += wait_h;
        let want_bps = (10_000 - (10_000 - lost_bps_after(hours)) * 99 / 100) as u64;
        e.wait(wait_h * 3600);
        e.deposit(5 * SOL); // leg 0 is owed 1 SOL of it
        let v = e.state();
        let floor = floor_of(decayed_rate(v.ref_rate[0], v.ref_time[0], e.now()));
        let to_vault = (floor * SOL as u128).div_ceil(RATE_SCALE) as u64;
        // One unit less for the vault is refused.
        expect_custom(skim_crank(&mut e, &attacker, &mine, 0, SOL, to_vault - 1, market - to_vault + 1), BELOW_FLOOR);
        skim_crank(&mut e, &attacker, &mine, 0, SOL, to_vault, market - to_vault).expect("attacker crank at the floor");
        let took = balance(&e.svm, &mine) - prev;
        prev += took;
        let bps = took as u128 * 10_000 / market as u128;
        println!("H-1: +{wait_h}h  vault got {to_vault} of {market} units, attacker kept {took} ({bps} bps)");
        assert!((bps as i64 - want_bps as i64).abs() <= 2, "attacker share {bps} bps, expected {want_bps}");
        shares.push(bps);
        let v = e.state();
        assert_eq!((v.ref_rate[0], v.ref_time[0]), (ref0, time0), "cranks at the floor move nothing");
    }
    // One honest crank of 0.2 SOL at the market price winds everything back.
    e.deposit(5 * SOL);
    e.crank(0, REF_MIN_LAMPORTS, 10_000).expect("honest sized crank");
    let v = e.state();
    assert_eq!((v.ref_rate[0], v.ref_time[0]), (ref0, e.now()));
    let to_vault = e.out_at(0, SOL / 2, 9_899);
    expect_custom(skim_crank(&mut e, &attacker, &mine, 0, SOL / 2, to_vault, 1), BELOW_FLOOR);
}

/// H-1b for a stock leg, stated plainly: with no price feed, the reference follows a
/// rising market only 0.5% per hour. If SOL jumps 20% against a stock in one go, a
/// crank may still pay the old reference less 1%, so 17.5% of that crank's tokens can
/// be kept by whoever cranks first. It closes as sized honest cranks step the
/// reference up. (For the burn and liquidity slots this is gone: see
/// `the_pool_slots_follow_the_pool_price_at_once_and_have_a_size_cap`.)
#[test]
fn h1b_remainder_on_stock_legs_after_a_jump_in_the_market() {
    let mut e = env();
    let attacker = Keypair::new();
    e.svm.airdrop(&attacker.pubkey(), SOL).unwrap();
    let mine = create_ata(&mut e.svm, &attacker, &attacker.pubkey(), &e.mints[0], &T22);
    e.deposit(50 * SOL);
    let market = e.out_at(0, SOL, 12_000);
    let to_vault = e.out_at(0, SOL, 9_901);
    skim_crank(&mut e, &attacker, &mine, 0, SOL, to_vault, market - to_vault).expect("crank at the floor");
    let bps = balance(&e.svm, &mine) as u128 * 10_000 / market as u128;
    println!("H-1b: after a 20% jump the first cranker can keep {bps} bps of that crank");
    assert!((1_740..=1_760).contains(&bps));
    // Honest sized cranks at the new market price step the reference up, one step an hour.
    for step in 1..=3u32 {
        e.wait(3600);
        e.crank(0, REF_MIN_LAMPORTS, 12_000).expect("honest crank");
        assert!(e.state().ref_rate[0] > RATES[0] / 1000 * (1000 + 5 * step as u128 - 1));
    }
}

/// M-1. One frozen component account used to stop every crank on every slot. Now only
/// the frozen leg itself cannot be bought (the token program refuses the delivery).
#[test]
fn m1_one_frozen_leg_no_longer_blocks_the_other_slots() {
    let mut e = env_lp(2_000, 2_000, 0);
    let b = burn_setup(&mut e);
    let rate = e.set_amm(RATE_SCALE * 50, DEPTH);
    e.deposit(20 * SOL);
    e.crank(0, SOL / 2, 10_000).expect("before the freeze");
    // Stand-in for the issuer's FreezeAccount on the vault's leg 0 account.
    let mut acc = e.svm.get_account(&e.vaults[0]).unwrap();
    acc.data[108] = 2;
    e.svm.set_account(e.vaults[0], acc).unwrap();
    for leg in 1..LEGS {
        e.crank(leg, SOL / 2, 10_000).expect("other legs still buy");
    }
    burn_crank(&mut e, &b, 2 * SOL, (rate * 2 * SOL as u128 / RATE_SCALE) as u64, 0, b.vault_sharp).expect("the burn slot still runs");
    assert!(e.crank(0, SOL / 2, 10_000).is_err(), "the frozen leg cannot receive");
    // A holder can still leave, skipping the frozen leg.
    let h = e.holder(SUPPLY / 10);
    assert!(e.redeem(&h, SUPPLY / 10, 0).is_err());
    e.redeem(&h, SUPPLY / 10, 1).expect("redeem skipping the frozen leg");
}

/// M-2. Twenty small overpaying cranks used to put the floor 2.6 times above the
/// market and stall the leg for days. Now a small crank is refused, and sized ones
/// inside the first hour move nothing.
#[test]
fn m2_small_cranks_cannot_pump_a_reference() {
    let mut e = env();
    let attacker = Keypair::new();
    e.svm.airdrop(&attacker.pubkey(), SOL).unwrap();
    e.deposit(50 * SOL);
    let small = REF_MIN_LAMPORTS / 20;
    let out = e.out_at(0, small, 10_500);
    expect_custom(skim_crank(&mut e, &attacker, &Pubkey::default(), 0, small, out, 0), TOO_SMALL);
    for _ in 0..20 {
        let out = e.out_at(0, MIN_LEG_LAMPORTS, 10_500);
        skim_crank(&mut e, &attacker, &Pubkey::default(), 0, MIN_LEG_LAMPORTS, out, 0).expect("overpaying crank");
    }
    assert_eq!(e.state().ref_rate[0], RATES[0]);
    e.crank(0, SOL, 10_000).expect("the honest market price still passes");
}

/// Reviewer 2, item 2. The cranker's signature is not passed on to the swap program,
/// so a swap that tries to act for the cranker (here: take the cranker's own wrapped
/// SOL) fails, whatever the transaction around it was signed by.
#[test]
fn the_crankers_signature_never_reaches_the_swap() {
    let mut e = env();
    e.deposit(5 * SOL);
    let cranker = Keypair::new();
    e.svm.airdrop(&cranker.pubkey(), 10 * SOL).unwrap();
    let my_wsol = create_ata(&mut e.svm, &cranker, &cranker.pubkey(), &WSOL_MINT, &TOK);
    let wrap = [
        solana_system_interface::instruction::transfer(&cranker.pubkey(), &my_wsol, 3 * SOL),
        spl_token_interface::instruction::sync_native(&TOK, &my_wsol).unwrap(),
    ];
    send(&mut e.svm, &wrap, &[&cranker]).expect("wrap");
    let out = e.out_at(0, SOL, 10_000);
    // The swap's authority is the cranker, and it takes 1 SOL from the vault as it
    // should plus 2 SOL from the cranker's own account.
    let (mut ops, mut accts) = e.swap_ops(0, SOL, out);
    ops.push(Op::Take(2 * SOL));
    accts.push(AccountMeta::new_readonly(WSOL_MINT, false));
    accts.push(AccountMeta::new(my_wsol, false));
    accts.push(AccountMeta::new(e.pool_wsol, false));
    let mut ix = e.crank_ix(&cranker.pubkey(), 0, SOL, out, ops, accts);
    let at = ix.accounts.iter().rposition(|m| m.pubkey == e.vault && !m.is_writable).unwrap();
    ix.accounts[at] = AccountMeta::new_readonly(cranker.pubkey(), true);
    let res = send(&mut e.svm, &[ix], &[&cranker]);
    assert!(res.is_err(), "a swap acting for the cranker must fail");
    assert_eq!(balance(&e.svm, &my_wsol), 3 * SOL);
    assert_eq!(e.pending(), 5 * SOL);
}

/// A leg whose vault token account does not exist is left out of a redeem. Nothing
/// extra is paid on the other legs.
#[test]
fn redeem_leaves_out_a_leg_with_no_vault_account_and_pays_nothing_extra() {
    let mut e = env();
    e.deposit(10 * SOL);
    for leg in [0, 1, 3, 4] {
        e.crank(leg, 2 * SOL, 10_000).expect("crank");
    }
    e.svm.set_account(e.vaults[2], solana_account::Account::default()).unwrap();
    let held: Vec<u64> = (0..LEGS).map(|i| if i == 2 { 0 } else { balance(&e.svm, &e.vaults[i]) }).collect();
    let h = e.holder(SUPPLY / 4);
    let sol_before = lamports(&e.svm, &h.0.pubkey());
    let pending = e.pending();
    e.redeem(&h, SUPPLY / 4, 0).expect("redeem");
    for i in [0, 1, 3, 4] {
        assert_eq!(balance(&e.svm, &h.2[i]), held[i] / 4, "leg {i}");
    }
    assert_eq!(balance(&e.svm, &h.2[2]), 0);
    assert_eq!(lamports(&e.svm, &h.0.pubkey()) - sol_before, pending / 4);
}

// ------------------------------------------------- second review, re-run
// The second reviewer's proofs of concept against commit 474cd37, turned round: each
// one now shows the attack refused, or its bounded remainder, and the new waiting
// states the fixes bring are pinned down.

/// R2-1. Before: sweeps of 0.1 SOL (too small to wind the loosening back, and leaving
/// the honest keeper nothing to wind it back with) took the floor to 90% under the true
/// price. Now a stock crank under 0.2 SOL is refused, so the SOL waits until there is
/// enough for a crank that anyone can make at the market price. The remainder: if the
/// attacker wins EVERY race for 50 days, each crank at exactly the floor, the take
/// stops at the cap. One honest crank puts it back to 1%.
#[test]
fn r2_1_small_sweeps_are_refused_and_the_take_stops_at_the_cap() {
    let mut e = env();
    let attacker = Keypair::new();
    e.svm.airdrop(&attacker.pubkey(), SOL).unwrap();
    let mine = create_ata(&mut e.svm, &attacker, &attacker.pubkey(), &e.mints[0], &T22);
    let (ref0, time0) = (e.state().ref_rate[0], e.state().ref_time[0]);
    let arrives = SOL / 10; // 0.1 SOL for leg 0 each 12 hours, as in the reviewer's run
    let cap_take = (10_000 - WORST_FLOOR_BPS) as u64;
    let (mut vault_got, mut attacker_got, mut market_total, mut waiting, mut cranks) = (0u64, 0u64, 0u64, 0u64, 0u32);
    for round in 1..=100u32 {
        e.wait(12 * 3600);
        e.deposit(5 * arrives);
        waiting += arrives;
        let v = e.state();
        let floor = floor_of(decayed_rate(v.ref_rate[0], v.ref_time[0], e.now()));
        if waiting < MIN_LEG_LAMPORTS {
            // The reviewer's sweep of what is there: refused, whatever price it pays.
            let to_vault = (floor * waiting as u128).div_ceil(RATE_SCALE) as u64;
            expect_custom(skim_crank(&mut e, &attacker, &mine, 0, waiting, to_vault, 1), TOO_SMALL);
            let out = e.out_at(0, waiting, 10_000);
            expect_custom(skim_crank(&mut e, &attacker, &mine, 0, waiting, out, 0), TOO_SMALL);
            continue;
        }
        // Enough for a crank. Worst case: the attacker gets there first, at the floor.
        let amount = MIN_LEG_LAMPORTS;
        let market = e.out_at(0, amount, 10_000);
        let to_vault = (floor * amount as u128).div_ceil(RATE_SCALE) as u64;
        expect_custom(skim_crank(&mut e, &attacker, &mine, 0, amount, to_vault - 1, market - to_vault + 1), BELOW_FLOOR);
        skim_crank(&mut e, &attacker, &mine, 0, amount, to_vault, market - to_vault).expect("crank at the floor");
        waiting -= amount;
        cranks += 1;
        vault_got += to_vault;
        attacker_got += market - to_vault;
        market_total += market;
        let bps = (market - to_vault) as u128 * 10_000 / market as u128;
        assert!(bps as u64 <= cap_take, "take {bps} bps is over the cap");
        if [1, 2, 3, 5, 10, 25, 50].contains(&cranks) {
            println!("R2-1: day {:>4.1}, crank {cranks:>2}: attacker keeps {bps} bps of this crank", round as f64 / 2.0);
        }
    }
    let v = e.state();
    assert_eq!((v.ref_rate[0], v.ref_time[0]), (ref0, time0));
    let last = 10_000 - (floor_of(decayed_rate(v.ref_rate[0], v.ref_time[0], e.now())) * 10_000 / ref0) as u64;
    let total_bps = attacker_got as u128 * 10_000 / market_total as u128;
    println!(
        "R2-1: cap {MAX_TOTAL_DECAY_BPS} bps. After 50 days the floor is {last} bps under the true price (was 9010 before the fix); \
         winning all {cranks} cranks the attacker kept {total_bps} bps of leg 0's tokens ({attacker_got} vs vault {vault_got})"
    );
    assert_eq!(last, cap_take);
    assert_eq!(cranks, 50);
    assert!(total_bps as u64 <= cap_take);
    assert_eq!(balance(&e.svm, &mine), attacker_got);
    // The floor stays there, however long: another ten years changes nothing.
    e.wait(10 * 365 * 86_400);
    let v = e.state();
    assert_eq!(10_000 - (floor_of(decayed_rate(v.ref_rate[0], v.ref_time[0], e.now())) * 10_000 / ref0) as u64, cap_take);
    // The honest crank that used to be impossible: as soon as the leg has 0.2 SOL anyone
    // can crank it at the market price, and that winds the loosening right back.
    e.deposit(2 * SOL);
    e.crank(0, MIN_LEG_LAMPORTS, 10_000).expect("honest crank at the market price");
    let v = e.state();
    assert_eq!((v.ref_rate[0], v.ref_time[0]), (ref0, e.now()));
    let to_vault = e.out_at(0, MIN_LEG_LAMPORTS, 9_899);
    expect_custom(skim_crank(&mut e, &attacker, &mine, 0, MIN_LEG_LAMPORTS, to_vault, 1), BELOW_FLOOR);
}

/// New waiting state from R2-1: a leg owed less than 0.2 SOL cannot be cranked. Its SOL
/// stays in the vault, is paid out by redeem like any other SOL, and the leg buys as
/// soon as small arrivals add up to 0.2 SOL. Nothing is lost to rounding on the way.
#[test]
fn a_leg_owed_less_than_the_smallest_crank_waits_and_reaches_it_from_small_arrivals() {
    let mut e = env();
    let each = 300_000_007u64; // 0.06 SOL a leg, with lamports left over by the division
    let mut sent = 0u64;
    for _ in 0..3 {
        e.deposit(each);
        sent += each;
        expect_custom(e.crank(0, sent / 5, 10_000), TOO_SMALL);
        expect_custom(e.crank(0, MIN_LEG_LAMPORTS - 1, 10_000), TOO_SMALL);
        expect_custom(e.crank(0, MIN_LEG_LAMPORTS, 10_000), NOT_OWED);
    }
    // A refused crank records nothing, and the SOL is all still there.
    assert_eq!(e.state().owed, [0; 7]);
    assert_eq!(e.pending(), sent);
    // A holder of a tenth of the supply redeems: a tenth of the waiting SOL, to the lamport.
    let h = e.holder(SUPPLY / 10);
    let before = lamports(&e.svm, &h.0.pubkey());
    e.redeem(&h, SUPPLY / 10, 0).expect("redeem while every leg waits");
    assert_eq!(lamports(&e.svm, &h.0.pubkey()) - before, sent / 10);
    let left = e.pending();
    assert_eq!(left, sent - sent / 10);
    // One more small arrival takes each leg over 0.2 SOL: every leg can be bought.
    e.deposit(each);
    let share = (left + each) / 5;
    assert!(share >= MIN_LEG_LAMPORTS);
    for leg in 0..LEGS {
        e.crank(leg, MIN_LEG_LAMPORTS, 10_000).expect("the leg buys once it has 0.2 SOL");
    }
    assert_eq!(e.state().owed[..LEGS], [share - MIN_LEG_LAMPORTS; LEGS]);
    // What is left under 0.2 SOL waits again; the few lamports the division left over
    // are split with the next arrival.
    expect_custom(e.crank(0, share - MIN_LEG_LAMPORTS, 10_000), TOO_SMALL);
    assert_eq!(e.pending(), left + each - 5 * MIN_LEG_LAMPORTS);
    assert!(e.pending() - e.state().owed.iter().sum::<u64>() < 5);
    // Exactly 0.2 SOL owed is enough: one lamport short is not.
    let mut e = env();
    e.deposit(5 * MIN_LEG_LAMPORTS - 1);
    expect_custom(e.crank(2, MIN_LEG_LAMPORTS, 10_000), NOT_OWED);
    e.deposit(1);
    e.crank(2, MIN_LEG_LAMPORTS, 10_000).expect("exactly 0.2 SOL");
    assert_eq!(e.state().owed[2], 0);
}

/// New waiting state from the cap: when a stock gets dearer in SOL than the cap allows,
/// its leg stops buying, for as long as the price stays there. The SOL is redeemable
/// the whole time and the leg buys again when the price is back inside the band.
#[test]
fn a_leg_whose_stock_got_dearer_than_the_cap_allows_waits_and_its_sol_stays_redeemable() {
    let mut e = env();
    e.deposit(10 * SOL); // 2 SOL for each leg
    // How much dearer the stock may get: the market rate (tokens per lamport) may fall
    // to WORST_FLOOR_BPS of the reference and no further.
    let dearer_pct = 10_000.0 * 100.0 / WORST_FLOOR_BPS as f64 - 100.0;
    println!("cap {MAX_TOTAL_DECAY_BPS} bps: worst floor {WORST_FLOOR_BPS} bps of the reference; a leg stops once its stock is more than {dearer_pct:.1}% dearer in SOL than at its reference");
    let outside = WORST_FLOOR_BPS - 5;
    e.wait(20 * 365 * 86_400);
    expect_custom(e.crank(0, SOL, outside), BELOW_FLOOR);
    expect_custom(e.crank(0, MIN_LEG_LAMPORTS, outside), BELOW_FLOOR);
    assert_eq!(e.state().ref_rate[0], RATES[0], "the stored reference does not move down");
    // The other legs are not held up.
    e.crank(1, SOL, 10_000).expect("another leg");
    // The stalled leg's SOL is paid out by redeem with the rest.
    let h = e.holder(SUPPLY / 4);
    let pending = e.pending();
    let before = lamports(&e.svm, &h.0.pubkey());
    e.redeem(&h, SUPPLY / 4, 0).expect("redeem");
    assert_eq!(lamports(&e.svm, &h.0.pubkey()) - before, pending / 4);
    assert_eq!(e.state().owed[0], 2 * SOL - 2 * SOL / 4);
    // Just inside the band it buys, at the worst price there can be.
    e.crank(0, MIN_LEG_LAMPORTS, WORST_FLOOR_BPS + 1).expect("inside the band");
    // Price back at the reference: it buys and the loosening is wound back.
    e.crank(0, SOL, 10_000).expect("price is back");
    assert_eq!(e.state().ref_time[0], e.now());
    expect_custom(e.crank(0, MIN_LEG_LAMPORTS, 9_890), BELOW_FLOOR);
}

/// Remainder that the cap brings: someone who pays over the market on one 0.2 SOL crank
/// an hour steps a reference up 0.5% a time. Once it is further above the market than
/// the cap can loosen, the leg waits until the market itself gets there. This measures
/// what that costs (the overpayment is a gift of tokens to the vault) and shows the SOL
/// stays redeemable.
#[test]
fn pushing_a_reference_past_the_cap_stalls_the_leg_and_costs_this_much() {
    let mut e = env();
    let attacker = Keypair::new();
    e.svm.airdrop(&attacker.pubkey(), SOL).unwrap();
    let amount = MIN_LEG_LAMPORTS;
    let market_out = e.out_at(0, amount, 10_000);
    let (mut steps, mut gift_units) = (0u32, 0u64);
    loop {
        let anchor = e.state().ref_rate[0];
        // Stalled for good once even the fully loosened floor is above the market.
        if floor_of(anchor / 10_000 * (10_000 - MAX_TOTAL_DECAY_BPS)) > RATES[0] {
            break;
        }
        e.wait(3600);
        e.deposit(5 * amount);
        // An honest crank at the market price right now would pass, or will once the
        // loosening catches up. The pusher gets in first, one step above the reference.
        let next = anchor / 10_000 * (10_000 + MAX_RAISE_BPS);
        let out = (next * amount as u128).div_ceil(RATE_SCALE) as u64 + 1;
        skim_crank(&mut e, &attacker, &Pubkey::default(), 0, amount, out, 0).expect("overpaying crank");
        assert!(e.state().ref_rate[0] > anchor);
        steps += 1;
        gift_units += out - market_out;
    }
    let gift_sol = gift_units as f64 / market_out as f64 * amount as f64 / SOL as f64;
    let up = e.state().ref_rate[0] as f64 / RATES[0] as f64;
    println!("cap {MAX_TOTAL_DECAY_BPS} bps: {steps} hourly cranks of 0.2 SOL, {gift_sol:.2} SOL of tokens given to the vault, push the reference {:.1}% above the market and stall the leg", (up - 1.0) * 100.0);
    assert!(steps >= 24, "at least a day of hourly cranks");
    // Stalled: the market price is refused now and after any wait.
    e.deposit(5 * SOL);
    expect_custom(e.crank(0, SOL, 10_000), BELOW_FLOOR);
    e.wait(20 * 365 * 86_400);
    expect_custom(e.crank(0, SOL, 10_000), BELOW_FLOOR);
    // The other legs buy, and the stalled leg's SOL is redeemable.
    e.crank(1, SOL, 10_000).expect("another leg");
    let h = e.holder(SUPPLY / 2);
    let pending = e.pending();
    let before = lamports(&e.svm, &h.0.pubkey());
    e.redeem(&h, SUPPLY / 2, 0).expect("redeem");
    assert_eq!(lamports(&e.svm, &h.0.pubkey()) - before, pending / 2);
    // It buys again once the market is inside the band of the pushed reference.
    let v = e.state();
    let floor = floor_of(decayed_rate(v.ref_rate[0], v.ref_time[0], e.now()));
    let out = (floor * amount as u128).div_ceil(RATE_SCALE) as u64;
    skim_crank(&mut e, &attacker, &Pubkey::default(), 0, amount, out, 0).expect("market back inside the band");
}

/// R2-2. Before: one 0.001 SOL crank on the burn slot started the 150-slot wait both
/// pool slots share, so dust could hold both shut. Now a crank on either slot must be
/// at least half of the largest crank the slot could make, so every wait that starts
/// has done at least half a window's work.
#[test]
fn r2_2_a_dust_crank_cannot_take_the_pool_slots_window() {
    let mut e = env_lp(3_333, 3_333, 0);
    let l = lp_setup(&mut e);
    let vault_sharp = create_ata(&mut e.svm, &e.admin.insecure_clone(), &e.vault, &e.sharp.pubkey(), &TOK);
    let b = BurnAccts { vault_sharp, pool_sharp: l.pool_sharp };
    let rate = e.set_amm(RATE_SCALE * 50, DEPTH);
    e.deposit(30 * SOL);
    let out = |a: u64| (rate * a as u128 / RATE_SCALE) as u64;
    let owed = 30 * SOL / 10_000 * 3_333;
    let cap = DEPTH / 400; // 2.5 SOL
    for i in 0..4 {
        if i > 0 {
            e.cooldown();
        }
        // The reviewer's dust crank, and anything else under half of the cap: refused.
        expect_custom(burn_crank(&mut e, &b, MIN_POOL_LAMPORTS, out(MIN_POOL_LAMPORTS), 0, b.vault_sharp), TOO_SMALL);
        expect_custom(burn_crank(&mut e, &b, cap / 2 - SOL / 100, out(cap / 2 - SOL / 100), 0, b.vault_sharp), TOO_SMALL);
        expect_custom(lp_crank(&mut e, &l, MIN_POOL_LAMPORTS, 50 * MIN_POOL_LAMPORTS, 0, l.lp_sharp, [l.lp_sharp, l.lp_wsol]), TOO_SMALL);
        // So the real crank is not shut out.
        burn_crank(&mut e, &b, 2 * SOL, out(2 * SOL), 0, b.vault_sharp).expect("the real crank");
        expect_custom(burn_crank(&mut e, &b, SOL, out(SOL), 0, b.vault_sharp), TOO_SOON);
    }
    assert_eq!(e.state().owed[5], owed - 8 * SOL);
    // Less than the cap left: at least half of what is left.
    e.cooldown();
    let left = owed - 8 * SOL;
    expect_custom(burn_crank(&mut e, &b, left / 2 - 1, out(left / 2 - 1), 0, b.vault_sharp), TOO_SMALL);
    burn_crank(&mut e, &b, left / 2 + 1, out(left / 2 + 1), 0, b.vault_sharp).expect("half of what is left");
    // The liquidity slot may spend half of what it is owed (the rest is the pairing):
    // its smallest crank is half of that, or half of the cap if that is less.
    e.cooldown();
    assert_eq!(e.state().owed[6], owed);
    let ok = [l.lp_sharp, l.lp_wsol];
    expect_custom(lp_crank(&mut e, &l, cap / 2 - SOL / 100, 50 * (cap / 2 - SOL / 100), 0, l.lp_sharp, ok), TOO_SMALL);
    lp_crank(&mut e, &l, cap / 2 + SOL / 100, 50 * (cap / 2 + SOL / 100), 0, l.lp_sharp, ok).expect("half of the cap");
    e.cooldown();
    lp_crank(&mut e, &l, cap - SOL / 100, 50 * (cap - SOL / 100), 0, l.lp_sharp, ok).expect("the cap");
    // Run the liquidity slot down: the largest crank allowed always passes, to the end.
    let mut rounds = 0;
    loop {
        let may = e.state().owed[6] / 2;
        if may < MIN_POOL_LAMPORTS {
            break;
        }
        e.cooldown();
        let amount = may.min(cap - SOL / 100);
        lp_crank(&mut e, &l, amount, 50 * amount, 0, l.lp_sharp, ok).expect("largest crank allowed");
        rounds += 1;
        assert!(rounds < 40);
    }
    assert!(e.state().owed[6] < 2 * MIN_POOL_LAMPORTS + 2, "nothing meaningful is stranded: {}", e.state().owed[6]);
}

/// The half rule at the edges: a slot owed very little, and a very shallow pool. In
/// each case some amount is always allowed, so the rule cannot stall a slot by itself.
#[test]
fn the_pool_slot_minimum_can_always_be_met() {
    // Owed 0.002 SOL: half is 0.001 SOL, the smallest crank there is.
    let mut e = env_burn(2_000);
    let b = burn_setup(&mut e);
    let rate = e.set_amm(RATE_SCALE * 50, DEPTH);
    let out = |a: u64| (rate * a as u128 / RATE_SCALE) as u64;
    e.deposit(10 * MIN_POOL_LAMPORTS);
    expect_custom(burn_crank(&mut e, &b, MIN_POOL_LAMPORTS - 1, out(MIN_POOL_LAMPORTS), 0, b.vault_sharp), TOO_SMALL);
    burn_crank(&mut e, &b, MIN_POOL_LAMPORTS, out(MIN_POOL_LAMPORTS), 0, b.vault_sharp).expect("half of 0.002 SOL");
    e.cooldown();
    burn_crank(&mut e, &b, MIN_POOL_LAMPORTS, out(MIN_POOL_LAMPORTS), 0, b.vault_sharp).expect("the rest");
    assert_eq!(e.state().owed[5], 0);
    // Owed an odd number of lamports: half rounds in the caller's favour by at most one.
    e.deposit(5 * (2 * MIN_POOL_LAMPORTS + 1));
    e.cooldown();
    expect_custom(burn_crank(&mut e, &b, MIN_POOL_LAMPORTS, out(MIN_POOL_LAMPORTS), 0, b.vault_sharp), TOO_SMALL);
    burn_crank(&mut e, &b, MIN_POOL_LAMPORTS + 1, out(MIN_POOL_LAMPORTS + 1), 0, b.vault_sharp).expect("half, rounded up");
    // A shallow pool (1 SOL deep, cap 0.0025 SOL) with plenty owed: half the cap.
    let mut e = env_burn(2_000);
    let b = burn_setup(&mut e);
    let rate = e.set_amm(RATE_SCALE * 50, SOL);
    let out = |a: u64| (rate * a as u128 / RATE_SCALE) as u64;
    e.deposit(100 * SOL);
    let cap = SOL / 400;
    expect_custom(burn_crank(&mut e, &b, cap + cap / 100, out(cap + cap / 100), 0, b.vault_sharp), TOO_BIG);
    expect_custom(burn_crank(&mut e, &b, cap / 2 - cap / 100, out(cap / 2 - cap / 100), 0, b.vault_sharp), TOO_SMALL);
    burn_crank(&mut e, &b, cap / 2 + cap / 100, out(cap / 2 + cap / 100), 0, b.vault_sharp).expect("half the cap");
    e.cooldown();
    burn_crank(&mut e, &b, cap - cap / 100, out(cap - cap / 100), 0, b.vault_sharp).expect("the cap");
    // A pool so shallow that its cap is under the smallest crank: the slot waits for
    // the pool to deepen (as before this change), and the SOL stays redeemable.
    e.cooldown();
    e.set_amm(RATE_SCALE * 50, SOL / 4);
    expect_custom(burn_crank(&mut e, &b, MIN_POOL_LAMPORTS, out(MIN_POOL_LAMPORTS), 0, b.vault_sharp), TOO_BIG);
    let h = e.holder(SUPPLY / 10);
    let (pending, left) = (e.pending(), supply(&e.svm, &e.sharp.pubkey()));
    let before = lamports(&e.svm, &h.0.pubkey());
    e.redeem(&h, SUPPLY / 10, 0).expect("redeem");
    assert_eq!(lamports(&e.svm, &h.0.pubkey()) - before, (pending as u128 * (SUPPLY / 10) as u128 / left as u128) as u64);
}

/// R2-5. The vault's own SHARP account is now checked on every crank, not only on the
/// buy and burn: a swap on a stock leg cannot leave a delegate or a close authority on
/// it, hand it to another owner, or take SHARP out of it.
#[test]
fn r2_5_the_vaults_sharp_account_is_checked_on_every_crank() {
    for case in 0..5 {
        let mut e = env_lp(2_000, 2_000, 0);
        let l = lp_setup(&mut e);
        let vault_sharp = create_ata(&mut e.svm, &e.admin.insecure_clone(), &e.vault, &e.sharp.pubkey(), &TOK);
        let b = BurnAccts { vault_sharp, pool_sharp: l.pool_sharp };
        e.set_amm(RATE_SCALE * 50, DEPTH);
        e.deposit(30 * SOL);
        // Someone left SHARP in the vault's account.
        let from = ata(&e.admin.pubkey(), &e.sharp.pubkey(), &TOK);
        let ix = spl_token_interface::instruction::transfer(&TOK, &from, &b.vault_sharp, &e.admin.pubkey(), &[], 777).unwrap();
        let admin = e.admin.insecure_clone();
        send(&mut e.svm, &[ix], &[&admin]).expect("donate");
        let out = e.out_at(3, SOL, 10_000);
        let (mut ops, mut accts) = e.swap_ops(3, SOL, out);
        match case {
            0 => {
                ops.push(Op::Approve(u64::MAX));
                accts.push(AccountMeta::new(b.vault_sharp, false));
                accts.push(AccountMeta::new_readonly(e.pool, false));
            }
            1 => {
                ops.push(Op::SetClose);
                accts.push(AccountMeta::new(b.vault_sharp, false));
            }
            2 => {
                ops.push(Op::SetOwner);
                accts.push(AccountMeta::new(b.vault_sharp, false));
            }
            3 => {
                ops.push(Op::Take(5));
                accts.push(AccountMeta::new_readonly(e.sharp.pubkey(), false));
                accts.push(AccountMeta::new(b.vault_sharp, false));
                accts.push(AccountMeta::new(b.pool_sharp, false));
            }
            _ => {}
        }
        if case < 4 {
            expect_custom(e.crank_ops(3, SOL, out, ops, accts), VAULT_TAMPERED);
            // The same on the liquidity slot.
            if case == 0 {
                e.set_amm(RATE_SCALE * 50, DEPTH);
            }
        } else {
            // Untouched, the crank passes and the SHARP is still there for the next burn.
            e.crank_ops(3, SOL, out, ops, accts).expect("honest crank");
            assert_eq!(balance(&e.svm, &b.vault_sharp), 777);
            lp_crank(&mut e, &l, 2 * SOL, 100 * SOL, 0, l.lp_sharp, [l.lp_sharp, l.lp_wsol]).expect("lp crank");
            assert_eq!(balance(&e.svm, &b.vault_sharp), 777);
        }
    }
    // Some other account in its place is refused before anything runs.
    let mut e = env();
    e.deposit(10 * SOL);
    let out = e.out_at(0, SOL, 10_000);
    let (ops, accts) = e.swap_ops(0, SOL, out);
    let stranger = Keypair::new();
    e.svm.airdrop(&stranger.pubkey(), SOL).unwrap();
    let mut ix = e.crank_ix(&stranger.pubkey(), 0, SOL, out, ops, accts);
    let n = sharp_vault::accounts::Crank {
        cranker: stranger.pubkey(),
        vault: e.vault,
        wsol_vault: e.wsol_vault,
        token_program: TOK,
        swap_program: mock_swap::id(),
        system_program: Pubkey::default(),
    }
    .to_account_metas(None)
    .len();
    assert_eq!(ix.accounts[n + LEGS].pubkey, ata(&e.vault, &e.sharp.pubkey(), &TOK));
    ix.accounts[n + LEGS].pubkey = ata(&e.admin.pubkey(), &e.sharp.pubkey(), &TOK);
    expect_custom(send(&mut e.svm, &[ix.clone()], &[&stranger]), BAD_VAULT);
    // Left out altogether: the first swap account lands in its place and is refused too.
    ix.accounts.remove(n + LEGS);
    expect_custom(send(&mut e.svm, &[ix], &[&stranger]), BAD_VAULT);
    // A vault whose SHARP account was never created still cranks its stock legs (the
    // account is only needed by the buy and burn).
    assert!(e.svm.get_account(&ata(&e.vault, &e.sharp.pubkey(), &TOK)).is_none());
    e.crank(0, SOL, 10_000).expect("stock crank with no SHARP account yet");
}
