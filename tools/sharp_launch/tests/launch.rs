//! Local LiteSVM tests for the launch transactions. Nothing here touches a real cluster.
//! Metaplex and Meteora DAMM v2 are the real programs, dumped read-only from mainnet;
//! the vault is the test build that whitelists the mock swap program instead of Jupiter.

use {
    anchor_lang::{
        solana_program::{
            instruction::{AccountMeta, Instruction},
            pubkey::Pubkey,
        },
        AccountDeserialize, InstructionData,
    },
    litesvm::{
        types::{FailedTransactionMetadata, TransactionMetadata},
        LiteSVM,
    },
    mock_swap::Op,
    sharp_launch::*,
    solana_keypair::Keypair,
    solana_message::{v0, AddressLookupTableAccount, Message, VersionedMessage},
    solana_signer::Signer,
    solana_transaction::versioned::VersionedTransaction,
};

const VAULT_SO: &[u8] = include_bytes!(concat!(env!("CARGO_TARGET_TMPDIR"), "/../test-deploy/sharp_vault.so"));
const MOCK_SO: &[u8] = include_bytes!(concat!(env!("CARGO_TARGET_TMPDIR"), "/../test-deploy/mock_swap.so"));
const META_SO: &[u8] = include_bytes!(concat!(env!("CARGO_TARGET_TMPDIR"), "/../test-deploy/mpl_token_metadata.so"));
const AMM_SO: &[u8] = include_bytes!(concat!(env!("CARGO_TARGET_TMPDIR"), "/../test-deploy/cp_amm.so"));

const SOL: u64 = 1_000_000_000;
const DECIMALS: u8 = 6;
const SUPPLY: u64 = 1_000_000_000 * 1_000_000;
const NAME: &str = "SHARP";
const SYMBOL: &str = "SHARP";
const URI: &str = "https://investwithmeh.io/sharp-v2-token.json";

type TxResult = Result<TransactionMetadata, FailedTransactionMetadata>;

fn tx_len(svm: &LiteSVM, ixs: &[Instruction], signers: &[&Keypair]) -> usize {
    let msg = Message::new_with_blockhash(ixs, Some(&signers[0].pubkey()), &svm.latest_blockhash());
    bincode::serialize(&VersionedTransaction::try_new(VersionedMessage::Legacy(msg), signers).unwrap()).unwrap().len()
}
fn send(svm: &mut LiteSVM, ixs: &[Instruction], signers: &[&Keypair]) -> TxResult {
    svm.expire_blockhash();
    let mut all = vec![compute_limit(1_000_000)];
    all.extend_from_slice(ixs);
    let msg = Message::new_with_blockhash(&all, Some(&signers[0].pubkey()), &svm.latest_blockhash());
    let tx = VersionedTransaction::try_new(VersionedMessage::Legacy(msg), signers).unwrap();
    assert!(bincode::serialize(&tx).unwrap().len() <= 1232, "transaction too large");
    svm.send_transaction(tx)
}
fn balance(svm: &LiteSVM, token_account: &Pubkey) -> u64 {
    svm.get_account(token_account).map(|a| u64::from_le_bytes(a.data[64..72].try_into().unwrap())).unwrap_or(0)
}
fn lamports(svm: &LiteSVM, key: &Pubkey) -> u64 {
    svm.get_account(key).map(|a| a.lamports).unwrap_or(0)
}

fn base() -> (LiteSVM, Keypair) {
    let mut svm = LiteSVM::new();
    svm.add_program(sharp_vault::id(), VAULT_SO).unwrap();
    svm.add_program(mock_swap::id(), MOCK_SO).unwrap();
    svm.add_program(METAPLEX, META_SO).unwrap();
    svm.add_program(CP_AMM, AMM_SO).unwrap();
    let mut data = vec![0u8; 82];
    data[44] = 9;
    data[45] = 1;
    svm.set_account(
        WSOL,
        solana_account::Account { lamports: svm.minimum_balance_for_rent_exemption(82), data, owner: TOK, executable: false, rent_epoch: 0 },
    )
    .unwrap();
    let josh = Keypair::new();
    svm.airdrop(&josh.pubkey(), 1_000 * SOL).unwrap();
    (svm, josh)
}

/// Step 1 as the launch script runs it.
fn launch_token(svm: &mut LiteSVM, josh: &Keypair) -> Keypair {
    let mint = Keypair::new();
    let ixs = token_ixs(&josh.pubkey(), &mint.pubkey(), NAME, SYMBOL, URI, DECIMALS, SUPPLY, svm.minimum_balance_for_rent_exemption(MINT_LEN));
    send(svm, &ixs, &[josh, &mint]).expect("token transaction");
    mint
}

fn make_legs(svm: &mut LiteSVM, payer: &Keypair) -> ([Pubkey; 5], [Pubkey; 5]) {
    let mut mints = [Pubkey::default(); 5];
    let mut programs = [T22; 5];
    programs[3] = TOK;
    for i in 0..5 {
        let m = Keypair::new();
        let ixs = vec![
            solana_system_interface::instruction::create_account(&payer.pubkey(), &m.pubkey(), svm.minimum_balance_for_rent_exemption(82), 82, &programs[i]),
            if programs[i] == T22 {
                spl_token_2022_interface::instruction::initialize_mint2(&T22, &m.pubkey(), &payer.pubkey(), None, 8).unwrap()
            } else {
                spl_token_interface::instruction::initialize_mint2(&TOK, &m.pubkey(), &payer.pubkey(), None, 8).unwrap()
            },
        ];
        send(svm, &ixs, &[payer, &m]).expect("leg mint");
        mints[i] = m.pubkey();
    }
    (mints, programs)
}

#[test]
fn token_comes_out_final_in_one_transaction() {
    let (mut svm, josh) = base();
    let mint = launch_token(&mut svm, &josh);
    let acc = svm.get_account(&mint.pubkey()).unwrap();
    assert_eq!(check_mint(&acc.owner, &acc.data, SUPPLY, DECIMALS), Vec::<String>::new());
    let md = svm.get_account(&metadata_pda(&mint.pubkey())).unwrap();
    assert_eq!(md.owner, METAPLEX);
    assert_eq!(check_metadata(&md.data, NAME, SYMBOL, URI), Vec::<String>::new());
    assert_eq!(parse_metadata(&md.data).unwrap().3, false);
    assert_eq!(md.data[323], 0, "is_mutable byte");
    assert_eq!(balance(&svm, &ata(&josh.pubkey(), &mint.pubkey(), &TOK)), SUPPLY);

    // Nobody can mint more, and Metaplex refuses any metadata update.
    let more = spl_token_interface::instruction::mint_to(&TOK, &mint.pubkey(), &ata(&josh.pubkey(), &mint.pubkey(), &TOK), &josh.pubkey(), &[], 1).unwrap();
    assert!(send(&mut svm, &[more], &[&josh]).is_err());
    // UpdateMetadataAccountV2 with new name / symbol / uri: refused, the data is immutable.
    let mut d = vec![15u8, 1];
    for s in ["OTHER", "OTHER", "https://example.com/other.json"] {
        d.extend_from_slice(&(s.len() as u32).to_le_bytes());
        d.extend_from_slice(s.as_bytes());
    }
    d.extend_from_slice(&[0, 0, 0, 0, 0]); // fee, no creators / collection / uses
    d.extend_from_slice(&[0, 0, 0]); // no authority change, no flags
    let upd = Instruction::new_with_bytes(METAPLEX, &d, vec![AccountMeta::new(metadata_pda(&mint.pubkey()), false), AccountMeta::new_readonly(josh.pubkey(), true)]);
    assert!(send(&mut svm, &[upd], &[&josh]).is_err());
    // Turning it mutable again is refused too.
    let upd = Instruction::new_with_bytes(METAPLEX, &[15u8, 0, 0, 0, 1, 1], vec![AccountMeta::new(metadata_pda(&mint.pubkey()), false), AccountMeta::new_readonly(josh.pubkey(), true)]);
    assert!(send(&mut svm, &[upd], &[&josh]).is_err());
    assert_eq!(check_metadata(&svm.get_account(&metadata_pda(&mint.pubkey())).unwrap().data, NAME, SYMBOL, URI), Vec::<String>::new());
}

#[test]
fn checks_catch_a_token_that_is_not_final() {
    let (mut svm, josh) = base();
    let mint = Keypair::new();
    let mut ixs = token_ixs(&josh.pubkey(), &mint.pubkey(), NAME, SYMBOL, URI, DECIMALS, SUPPLY, svm.minimum_balance_for_rent_exemption(MINT_LEN));
    ixs.pop(); // leave the mint authority in place
    send(&mut svm, &ixs, &[&josh, &mint]).unwrap();
    let acc = svm.get_account(&mint.pubkey()).unwrap();
    assert_eq!(check_mint(&acc.owner, &acc.data, SUPPLY, DECIMALS), vec!["mint authority is still set".to_string()]);
    assert_eq!(check_mint(&acc.owner, &acc.data, SUPPLY + 1, 9).len(), 3);
    assert_eq!(check_mint(&T22, &acc.data, SUPPLY, DECIMALS).len(), 2);
    let md = svm.get_account(&metadata_pda(&mint.pubkey())).unwrap();
    assert_eq!(check_metadata(&md.data, NAME, SYMBOL, "https://example.com/x.json").len(), 1);
}

#[test]
fn vault_opens_with_its_token_accounts() {
    let (mut svm, josh) = base();
    let mint = launch_token(&mut svm, &josh);
    let (mints, programs) = make_legs(&mut svm, &josh);
    let rates = [1_000_000_000_000u128; 7];
    let ixs = init_ixs(&josh.pubkey(), &mint.pubkey(), &mints, &programs, rates, 3333, 3333, 150);
    assert!(tx_len(&svm, &ixs, &[&josh, &mint]) <= 1232, "init does not fit one transaction");
    send(&mut svm, &ixs, &[&josh, &mint]).expect("init");
    let vault = vault_pda(&mint.pubkey());
    let v = sharp_vault::Vault::try_deserialize(&mut &svm.get_account(&vault).unwrap().data[..]).unwrap();
    assert_eq!((v.burn_bps, v.lp_bps, v.redeem_fee_bps, v.mints), (3333, 3333, 150, mints));
    // The lp address and the pool are fixed by the program from the SHARP mint alone.
    let lp = lp_pda(&mint.pubkey());
    assert_eq!((v.lp, v.pool, v.lp_liquidity), (lp, pool_keys(&mint.pubkey(), &Pubkey::default()).pool, 0));
    let ixs = lp_account_ixs(&josh.pubkey(), &mint.pubkey());
    send(&mut svm, &ixs, &[&josh]).expect("lp accounts");
    assert!(svm.get_account(&ata(&lp, &mint.pubkey(), &TOK)).is_some());
    assert!(svm.get_account(&ata(&lp, &WSOL, &TOK)).is_some());
    for i in 0..5 {
        assert!(svm.get_account(&ata(&vault, &mints[i], &programs[i])).is_some());
    }
    assert!(svm.get_account(&ata(&vault, &WSOL, &TOK)).is_some());
    assert!(svm.get_account(&ata(&vault, &mint.pubkey(), &TOK)).is_some());
}

struct Pool {
    svm: LiteSVM,
    josh: Keypair,
    mint: Keypair,
    nft: Keypair,
    liquidity: u128,
    cost: u64,
}

/// Steps 1 and 4: token, then the pool seeded with the whole supply and 5 SOL at 1%.
fn launch_pool() -> Pool {
    let (mut svm, josh) = base();
    let mint = launch_token(&mut svm, &josh);
    let nft = Keypair::new();
    let before = lamports(&svm, &josh.pubkey());
    let (ixs, liquidity) = pool_ixs(&josh.pubkey(), &mint.pubkey(), &nft.pubkey(), SUPPLY, 5 * SOL, 100);
    if let Err(e) = send(&mut svm, &ixs, &[&josh, &nft]) {
        panic!("pool: {:?}\n{:#?}", e.err, e.meta.logs);
    }
    let cost = before - lamports(&svm, &josh.pubkey()) - 5 * SOL;
    Pool { svm, josh, mint, nft, liquidity, cost }
}

impl Pool {
    fn keys(&self) -> PoolKeys {
        pool_keys(&self.mint.pubkey(), &self.nft.pubkey())
    }
    fn position(&self) -> (u64, u128, u128, u128) {
        parse_position(&self.svm.get_account(&self.keys().position).unwrap().data).unwrap()
    }
    /// A stranger buys SHARP with `sol_in` lamports, then sells it all back.
    fn trade(&mut self, sol_in: u64) {
        let t = Keypair::new();
        self.svm.airdrop(&t.pubkey(), sol_in + SOL).unwrap();
        let (sharp, w) = (self.mint.pubkey(), ata(&t.pubkey(), &WSOL, &TOK));
        let ixs = vec![
            spl_associated_token_account_interface::instruction::create_associated_token_account_idempotent(&t.pubkey(), &t.pubkey(), &WSOL, &TOK),
            spl_associated_token_account_interface::instruction::create_associated_token_account_idempotent(&t.pubkey(), &t.pubkey(), &sharp, &TOK),
            solana_system_interface::instruction::transfer(&t.pubkey(), &w, sol_in),
            spl_token_interface::instruction::sync_native(&TOK, &w).unwrap(),
            swap_ix(&t.pubkey(), &sharp, &self.nft.pubkey(), true, sol_in),
        ];
        if let Err(e) = send(&mut self.svm, &ixs, &[&t]) {
            panic!("buy: {:?}\n{:#?}", e.err, e.meta.logs);
        }
        let got = balance(&self.svm, &ata(&t.pubkey(), &sharp, &TOK));
        assert!(got > 0);
        let sell = swap_ix(&t.pubkey(), &sharp, &self.nft.pubkey(), false, got);
        if let Err(e) = send(&mut self.svm, &[sell], &[&t]) {
            panic!("sell: {:?}\n{:#?}", e.err, e.meta.logs);
        }
    }
    fn collect(&mut self) -> TxResult {
        let ixs = collect_ixs(&self.josh.pubkey(), &self.mint.pubkey(), &self.nft.pubkey());
        send(&mut self.svm, &ixs, &[&self.josh])
    }
}

#[test]
fn pool_is_created_and_seeded_with_everything() {
    let p = launch_pool();
    let k = p.keys();
    println!("pool creation cost beyond the seed: {} lamports", p.cost);
    // Whole supply in the pool (rounding dust aside), nothing loose in the launch wallet.
    let in_pool = balance(&p.svm, &k.vault_a);
    let kept = balance(&p.svm, &ata(&p.josh.pubkey(), &p.mint.pubkey(), &TOK));
    assert_eq!(in_pool + kept, SUPPLY);
    assert!(kept <= SUPPLY / 1_000_000, "kept {kept}");
    let sol = balance(&p.svm, &k.vault_b);
    assert!(sol <= 5 * SOL && sol >= 5 * SOL - 5_000, "sol in pool {sol}");
    // The temporary wrapped SOL account is gone again.
    assert!(p.svm.get_account(&ata(&p.josh.pubkey(), &WSOL, &TOK)).map(|a| a.lamports == 0).unwrap_or(true));
    let (_, unlocked, vested, locked) = p.position();
    assert_eq!((unlocked, vested, locked), (p.liquidity, 0, 0));
    // The position NFT sits in the launch wallet's name.
    let nft = p.svm.get_account(&k.nft_account).unwrap();
    assert_eq!(&nft.data[32..64], p.josh.pubkey().as_ref());
}

#[test]
fn fees_are_collected_in_sol_and_go_straight_to_the_vault() {
    let mut p = launch_pool();
    let vault = vault_pda(&p.mint.pubkey());
    p.trade(2 * SOL);
    let (fee_b, ..) = p.position();
    let _ = fee_b;
    let (josh_before, vault_before) = (lamports(&p.svm, &p.josh.pubkey()), lamports(&p.svm, &vault));
    let sharp_before = balance(&p.svm, &ata(&p.josh.pubkey(), &p.mint.pubkey(), &TOK));
    if let Err(e) = p.collect() {
        panic!("collect: {:?}\n{:#?}", e.err, e.meta.logs);
    }
    let got = lamports(&p.svm, &vault) - vault_before;
    println!("fees to the vault from 2 SOL in and back out at 1%: {got} lamports");
    // Two trades of about 2 SOL at 1%, LP keeps 80%: about 0.032 SOL (plus the account rent).
    assert!(got > 30_000_000 && got < 40_000_000, "vault received {got}");
    // No fee is paid in SHARP, and the collector's own SOL only went down (fees, rent).
    assert_eq!(balance(&p.svm, &ata(&p.josh.pubkey(), &p.mint.pubkey(), &TOK)), sharp_before);
    assert!(lamports(&p.svm, &p.josh.pubkey()) < josh_before);
    assert!(p.svm.get_account(&ata(&p.josh.pubkey(), &WSOL, &TOK)).map(|a| a.lamports == 0).unwrap_or(true));
}

#[test]
fn only_the_position_holder_can_collect() {
    let mut p = launch_pool();
    p.trade(SOL);
    let thief = Keypair::new();
    p.svm.airdrop(&thief.pubkey(), SOL).unwrap();
    let mut ixs = collect_ixs(&p.josh.pubkey(), &p.mint.pubkey(), &p.nft.pubkey());
    // Same claim, but signed by someone else and paid to their accounts.
    let k = p.keys();
    let c = &mut ixs[2];
    c.accounts[3].pubkey = ata(&thief.pubkey(), &p.mint.pubkey(), &TOK);
    c.accounts[4].pubkey = ata(&thief.pubkey(), &WSOL, &TOK);
    c.accounts[10].pubkey = thief.pubkey();
    assert_eq!(c.accounts[9].pubkey, k.nft_account);
    let pre = vec![
        spl_associated_token_account_interface::instruction::create_associated_token_account_idempotent(&thief.pubkey(), &thief.pubkey(), &WSOL, &TOK),
        spl_associated_token_account_interface::instruction::create_associated_token_account_idempotent(&thief.pubkey(), &thief.pubkey(), &p.mint.pubkey(), &TOK),
        ixs[2].clone(),
    ];
    assert!(send(&mut p.svm, &pre, &[&thief]).is_err());
}

#[test]
fn locked_for_good_and_fees_still_collect() {
    let mut p = launch_pool();
    let vault = vault_pda(&p.mint.pubkey());
    let (_, unlocked, ..) = p.position();
    let lock = lock_ix(&p.josh.pubkey(), &p.mint.pubkey(), &p.nft.pubkey(), unlocked);
    if let Err(e) = send(&mut p.svm, &[lock], &[&p.josh]) {
        panic!("lock: {:?}\n{:#?}", e.err, e.meta.logs);
    }
    let (_, unlocked, vested, locked) = p.position();
    assert_eq!((unlocked, vested, locked), (0, 0, p.liquidity));

    // remove_all_liquidity now has nothing it may take out.
    let k = p.keys();
    let j = p.josh.pubkey();
    let w = ata(&j, &WSOL, &TOK);
    let mut d = vec![10, 51, 61, 35, 112, 105, 24, 85];
    d.extend_from_slice(&[0u8; 16]);
    let remove = Instruction::new_with_bytes(
        CP_AMM,
        &d,
        vec![
            AccountMeta::new_readonly(CP_AMM_AUTHORITY, false),
            AccountMeta::new(k.pool, false),
            AccountMeta::new(k.position, false),
            AccountMeta::new(ata(&j, &p.mint.pubkey(), &TOK), false),
            AccountMeta::new(w, false),
            AccountMeta::new(k.vault_a, false),
            AccountMeta::new(k.vault_b, false),
            AccountMeta::new_readonly(p.mint.pubkey(), false),
            AccountMeta::new_readonly(WSOL, false),
            AccountMeta::new_readonly(k.nft_account, false),
            AccountMeta::new_readonly(j, true),
            AccountMeta::new_readonly(TOK, false),
            AccountMeta::new_readonly(TOK, false),
            AccountMeta::new_readonly(k.event_authority, false),
            AccountMeta::new_readonly(CP_AMM, false),
        ],
    );
    let mk = spl_associated_token_account_interface::instruction::create_associated_token_account_idempotent(&j, &j, &WSOL, &TOK);
    let (a_before, b_before) = (balance(&p.svm, &k.vault_a), balance(&p.svm, &k.vault_b));
    let _ = send(&mut p.svm, &[mk, remove], &[&p.josh]);
    assert_eq!((balance(&p.svm, &k.vault_a), balance(&p.svm, &k.vault_b)), (a_before, b_before), "locked liquidity left the pool");
    let close = spl_token_interface::instruction::close_account(&TOK, &w, &j, &j, &[]).unwrap();
    let _ = send(&mut p.svm, &[close], &[&p.josh]);

    p.trade(2 * SOL);
    let before = lamports(&p.svm, &vault);
    if let Err(e) = p.collect() {
        panic!("collect after lock: {:?}\n{:#?}", e.err, e.meta.logs);
    }
    assert!(lamports(&p.svm, &vault) - before > 30_000_000);
}

#[test]
fn crank_through_the_builder_with_a_lookup_table() {
    let (mut svm, josh) = base();
    let mint = launch_token(&mut svm, &josh);
    let sharp = mint.pubkey();
    let (mints, programs) = make_legs(&mut svm, &josh);
    let rate = sharp_vault::RATE_SCALE / 10;
    send(&mut svm, &init_ixs(&josh.pubkey(), &sharp, &mints, &programs, [rate; 7], 0, 0, 150), &[&josh, &mint]).expect("init");
    let vault = vault_pda(&sharp);
    send(&mut svm, &[solana_system_interface::instruction::transfer(&josh.pubkey(), &vault, SOL)], &[&josh]).unwrap();

    // Mock pool with leg 0 inventory.
    let pool = Pubkey::find_program_address(&[b"pool"], &mock_swap::id()).0;
    let mk = |m: &Pubkey, p: &Pubkey| spl_associated_token_account_interface::instruction::create_associated_token_account_idempotent(&josh.pubkey(), &pool, m, p);
    let fill = spl_token_2022_interface::instruction::mint_to(&T22, &mints[0], &ata(&pool, &mints[0], &T22), &josh.pubkey(), &[], u64::MAX / 4).unwrap();
    send(&mut svm, &[mk(&mints[0], &T22), mk(&WSOL, &TOK), fill], &[&josh]).unwrap();

    let amount = SOL / 5;
    let out = (amount as u128 * rate / sharp_vault::RATE_SCALE) as u64;
    // What Jupiter's swap-instructions response looks like, with the mock as the program.
    let accounts: Vec<serde_json::Value> = [
        (vault, true, false),
        (pool, false, false),
        (TOK, false, false),
        (WSOL, false, false),
        (ata(&vault, &WSOL, &TOK), false, true),
        (ata(&pool, &WSOL, &TOK), false, true),
        (mints[0], false, false),
        (ata(&pool, &mints[0], &T22), false, true),
        (ata(&vault, &mints[0], &T22), false, true),
        (T22, false, false),
    ]
    .iter()
    .map(|(k, s, w)| serde_json::json!({"pubkey": k.to_string(), "isSigner": s, "isWritable": w}))
    .collect();
    use base64::Engine;
    let json = serde_json::json!({
        "swapInstruction": {
            "programId": mock_swap::id().to_string(),
            "accounts": accounts,
            "data": base64::engine::general_purpose::STANDARD.encode(mock_swap::instruction::Run { ops: vec![Op::Take(amount), Op::Give(out)] }.data()),
        },
        "addressLookupTableAddresses": [],
    });
    let (program, metas, data, tables) = parse_jupiter_swap(&json).unwrap();
    assert!(tables.is_empty());

    // The vault's own lookup table, made and frozen by the launch wallet.
    // The vault's own lookup table (made with the solana CLI at launch; written directly here).
    let addresses = vault_addresses(&sharp, &mints, &programs);
    let table = Keypair::new().pubkey();
    let mut d = vec![0u8; 56];
    d[0] = 1;
    d[4..12].copy_from_slice(&u64::MAX.to_le_bytes());
    for a in &addresses {
        d.extend_from_slice(a.as_ref());
    }
    svm.set_account(table, solana_account::Account { lamports: SOL, data: d, owner: ALT_PROGRAM, executable: false, rent_epoch: 0 }).unwrap();
    let stored = parse_alt(&svm.get_account(&table).unwrap().data);
    assert_eq!(stored, addresses);
    svm.warp_to_slot(2_000);

    let cranker = Keypair::new();
    svm.airdrop(&cranker.pubkey(), SOL).unwrap();
    let ix = crank_ix(&cranker.pubkey(), &sharp, &mints, &programs, 0, amount, out, &program, &metas, data);
    svm.expire_blockhash();
    let lookups = [AddressLookupTableAccount { key: table, addresses: stored }];
    let ixs = [compute_limit(600_000), ix];
    let legacy = bincode::serialize(&VersionedTransaction::try_new(VersionedMessage::Legacy(Message::new_with_blockhash(&ixs, Some(&cranker.pubkey()), &svm.latest_blockhash())), &[&cranker]).unwrap()).unwrap().len();
    let msg = v0::Message::try_compile(&cranker.pubkey(), &ixs, &lookups, svm.latest_blockhash()).unwrap();
    let tx = VersionedTransaction::try_new(VersionedMessage::V0(msg), &[&cranker]).unwrap();
    let with_table = bincode::serialize(&tx).unwrap().len();
    println!("crank transaction: {legacy} bytes plain, {with_table} bytes with the vault lookup table");
    assert!(with_table < legacy);
    if let Err(e) = svm.send_transaction(tx) {
        panic!("crank: {:?}\n{:#?}", e.err, e.meta.logs);
    }
    assert_eq!(balance(&svm, &ata(&vault, &mints[0], &T22)), out);
    let v = sharp_vault::Vault::try_deserialize(&mut &svm.get_account(&vault).unwrap().data[..]).unwrap();
    assert_eq!(v.owed[0], 0);
    assert_eq!(v.owed[1], amount);
}

#[test]
fn pool_math_matches_the_seed() {
    let (sqrt_price, l) = pool_math(SUPPLY, 5 * SOL);
    // price = lamports per SHARP base unit, as a Q64.64 square root
    let p = (sqrt_price as f64 / 2f64.powi(64)).powi(2);
    assert!((p / (5.0 * SOL as f64 / SUPPLY as f64) - 1.0).abs() < 1e-9);
    assert!(l > 0);
    assert_eq!(rate_from_quote(1_000_000_000, 250_000_000), sharp_vault::RATE_SCALE / 4);
    // 1 SOL fresh at 20% burn: 0.2 to the burn slot, 0.16 to each leg, on top of what is owed.
    assert_eq!(plan([5, 0, 0, 0, 0, 7, 0], 2000, 0, SOL + 12), [160_000_005, 160_000_000, 160_000_000, 160_000_000, 160_000_000, 200_000_007, 0]);
    // Thirds: 1 SOL fresh is 0.3333 burn, 0.3333 liquidity, 0.06668 to each stock.
    assert_eq!(plan([0; 7], 3333, 3333, SOL), [66_680_000, 66_680_000, 66_680_000, 66_680_000, 66_680_000, 333_300_000, 333_300_000]);
}

// ------------------------------------------------------------ liquidity slot
// Real Meteora DAMM v2 program; the swap leg uses the mock (test build of the vault).

const POOL_PRICE_OFF: u32 = 6020;
const BAD_POSITION: u32 = 6018;
const ZERO_AMOUNT: u32 = 6013;

fn custom(res: &TxResult) -> Option<u32> {
    let s = format!("{:?}", res.as_ref().err()?.err);
    let at = s.find("Custom(")? + 7;
    s[at..].split(')').next()?.parse().ok()
}
fn wait(svm: &mut LiteSVM, secs: i64) {
    let mut c = svm.get_sysvar::<solana_clock::Clock>();
    c.unix_timestamp += secs;
    svm.set_sysvar(&c);
}

struct Lp {
    p: Pool,
    mints: [Pubkey; 5],
    programs: [Pubkey; 5],
    lp_nft: Keypair,
    mock_pool: Pubkey,
    trader: Keypair,
}

/// The launch in script order: token, vault (thirds), lp accounts, pool with 5 SOL,
/// lock, the lp address's own empty position. Then a trader buys `pre_buy` lamports of
/// SHARP; half of it stocks the mock swap pool, half stays with the trader.
/// `start_bps` scales the SHARP starting rates against the seed price.
fn launch_lp(pre_buy: u64, start_bps: u128) -> Lp {
    let (mut svm, josh) = base();
    let mint = launch_token(&mut svm, &josh);
    let sharp = mint.pubkey();
    let (mints, programs) = make_legs(&mut svm, &josh);
    let seed_rate = SUPPLY as u128 * sharp_vault::RATE_SCALE / (5 * SOL) as u128;
    let mut rates = [sharp_vault::RATE_SCALE / 10; 7];
    rates[5] = seed_rate * start_bps / 10_000;
    rates[6] = rates[5];
    send(&mut svm, &init_ixs(&josh.pubkey(), &sharp, &mints, &programs, rates, 3333, 3333, 150), &[&josh, &mint]).expect("init");
    send(&mut svm, &lp_account_ixs(&josh.pubkey(), &sharp), &[&josh]).expect("lp accounts");
    let nft = Keypair::new();
    let (ixs, liquidity) = pool_ixs(&josh.pubkey(), &sharp, &nft.pubkey(), SUPPLY, 5 * SOL, 100);
    send(&mut svm, &ixs, &[&josh, &nft]).expect("pool");
    send(&mut svm, &[lock_ix(&josh.pubkey(), &sharp, &nft.pubkey(), liquidity)], &[&josh]).expect("lock");
    // Anyone can make the lp address's position: a stranger pays, the lp address signs nothing.
    let (maker, lp_nft) = (Keypair::new(), Keypair::new());
    svm.airdrop(&maker.pubkey(), SOL).unwrap();
    let r = send(&mut svm, &[lp_position_ix(&maker.pubkey(), &sharp, &lp_nft.pubkey())], &[&maker, &lp_nft]);
    if let Err(e) = &r {
        panic!("lp position: {:?}\n{:#?}", e.err, e.meta.logs);
    }
    println!("lp position: {} compute units, cost {} lamports", r.unwrap().compute_units_consumed, SOL - lamports(&svm, &maker.pubkey()));

    let trader = Keypair::new();
    svm.airdrop(&trader.pubkey(), pre_buy + 10 * SOL).unwrap();
    let t = trader.pubkey();
    let w = ata(&t, &WSOL, &TOK);
    let mock_pool = Pubkey::find_program_address(&[b"pool"], &mock_swap::id()).0;
    let mk = |o: &Pubkey, m: &Pubkey| spl_associated_token_account_interface::instruction::create_associated_token_account_idempotent(&t, o, m, &TOK);
    let ixs = vec![
        mk(&t, &WSOL),
        mk(&t, &sharp),
        mk(&mock_pool, &sharp),
        mk(&mock_pool, &WSOL),
        solana_system_interface::instruction::transfer(&t, &w, pre_buy),
        spl_token_interface::instruction::sync_native(&TOK, &w).unwrap(),
        swap_ix(&t, &sharp, &nft.pubkey(), true, pre_buy),
    ];
    send(&mut svm, &ixs, &[&trader]).expect("pre-buy");
    let got = balance(&svm, &ata(&t, &sharp, &TOK));
    let give = spl_token_interface::instruction::transfer(&TOK, &ata(&t, &sharp, &TOK), &ata(&mock_pool, &sharp, &TOK), &t, &[], got / 2).unwrap();
    send(&mut svm, &[give], &[&trader]).expect("stock the mock pool");
    Lp { p: Pool { svm, josh, mint, nft, liquidity, cost: 0 }, mints, programs, lp_nft, mock_pool, trader }
}

impl Lp {
    fn sharp(&self) -> Pubkey {
        self.p.mint.pubkey()
    }
    fn vault(&self) -> sharp_vault::Vault {
        sharp_vault::Vault::try_deserialize(&mut &self.p.svm.get_account(&vault_pda(&self.sharp())).unwrap().data[..]).unwrap()
    }
    fn deposit(&mut self, amount: u64) {
        let ix = solana_system_interface::instruction::transfer(&self.p.josh.pubkey(), &vault_pda(&self.sharp()), amount);
        send(&mut self.p.svm, &[ix], &[&self.p.josh]).unwrap();
    }
    fn sqrt_price(&self) -> u128 {
        parse_pool_sqrt_price(&self.p.svm.get_account(&self.p.keys().pool).unwrap().data).unwrap()
    }
    /// SHARP base units per lamport at the pool's price, times RATE_SCALE.
    fn pool_rate(&self) -> u128 {
        sharp_vault::pool_rate(self.sqrt_price()).unwrap()
    }
    fn lp_balances(&self) -> (u64, u64) {
        let lp = lp_pda(&self.sharp());
        (balance(&self.p.svm, &ata(&lp, &self.sharp(), &TOK)), balance(&self.p.svm, &ata(&lp, &WSOL, &TOK)))
    }
    fn lp_position(&self) -> (u64, u128, u128, u128) {
        parse_position(&self.p.svm.get_account(&pool_keys(&self.sharp(), &self.lp_nft.pubkey()).position).unwrap().data).unwrap()
    }
    /// Liquidity slot crank through the builder: the mock sells SHARP 1% under the pool
    /// price (what a 1% pool fee does), delivered to `to`.
    fn lp_crank_to(&mut self, amount: u64, to: Pubkey) -> TxResult {
        let sharp = self.sharp();
        let vault = vault_pda(&sharp);
        let out = (amount as u128 * self.pool_rate() / sharp_vault::RATE_SCALE * 99 / 100) as u64;
        let metas = vec![
            AccountMeta::new_readonly(vault, true),
            AccountMeta::new_readonly(self.mock_pool, false),
            AccountMeta::new_readonly(TOK, false),
            AccountMeta::new_readonly(WSOL, false),
            AccountMeta::new(ata(&vault, &WSOL, &TOK), false),
            AccountMeta::new(ata(&self.mock_pool, &WSOL, &TOK), false),
            AccountMeta::new_readonly(sharp, false),
            AccountMeta::new(ata(&self.mock_pool, &sharp, &TOK), false),
            AccountMeta::new(to, false),
        ];
        let data = mock_swap::instruction::Run { ops: vec![Op::Take(amount), Op::Give(out)] }.data();
        let cranker = Keypair::new();
        self.p.svm.airdrop(&cranker.pubkey(), SOL).unwrap();
        let ix = crank_ix(&cranker.pubkey(), &sharp, &self.mints, &self.programs, 6, amount, out, &mock_swap::id(), &metas, data);
        send(&mut self.p.svm, &[ix], &[&cranker])
    }
    fn lp_crank(&mut self, amount: u64) -> TxResult {
        let to = ata(&lp_pda(&self.sharp()), &self.sharp(), &TOK);
        self.lp_crank_to(amount, to)
    }
    /// Everything the lp accounts can pay for at the pool's price.
    fn full_liquidity(&self) -> u128 {
        let (a, b) = self.lp_balances();
        liquidity_for(self.sqrt_price(), a, b)
    }
    fn lp_add(&mut self, liquidity: u128) -> TxResult {
        let caller = Keypair::new();
        self.p.svm.airdrop(&caller.pubkey(), SOL).unwrap();
        let ix = lp_add_ix(&caller.pubkey(), &self.sharp(), &self.lp_nft.pubkey(), liquidity);
        let r = send(&mut self.p.svm, &[ix], &[&caller]);
        if r.is_ok() {
            assert!(SOL - lamports(&self.p.svm, &caller.pubkey()) <= 10_000, "the caller pays the transaction fee only");
        }
        r
    }
    fn pump(&mut self, sol_in: u64) {
        let t = self.trader.pubkey();
        let ixs = vec![
            solana_system_interface::instruction::transfer(&t, &ata(&t, &WSOL, &TOK), sol_in),
            spl_token_interface::instruction::sync_native(&TOK, &ata(&t, &WSOL, &TOK)).unwrap(),
            swap_ix(&t, &self.sharp(), &self.p.nft.pubkey(), true, sol_in),
        ];
        send(&mut self.p.svm, &ixs, &[&self.trader]).expect("buy");
    }
    fn dump(&mut self, sharp_in: u64) {
        let ix = swap_ix(&self.trader.pubkey(), &self.sharp(), &self.p.nft.pubkey(), false, sharp_in);
        send(&mut self.p.svm, &[ix], &[&self.trader]).expect("sell");
    }
}

#[test]
fn liquidity_slot_adds_to_the_real_pool_and_locks_every_add() {
    let mut l = launch_lp(SOL / 5, 9_000);
    let k = l.p.keys();
    let lp = lp_pda(&l.sharp());
    // The lp address owns the position's NFT account; the position starts empty.
    let nft_acct = l.p.svm.get_account(&pool_keys(&l.sharp(), &l.lp_nft.pubkey()).nft_account).unwrap();
    assert_eq!(&nft_acct.data[32..64], lp.as_ref());
    assert_eq!(l.lp_position(), (0, 0, 0, 0));

    l.deposit(3 * SOL);
    let amount = SOL / 20;
    let r = l.lp_crank(amount);
    if let Err(e) = &r {
        panic!("lp crank: {:?}\n{:#?}", e.err, e.meta.logs);
    }
    println!("lp crank (mock swap): {} compute units", r.unwrap().compute_units_consumed);
    let (a, b) = l.lp_balances();
    assert!(a > 0);
    assert_eq!(b, amount, "SOL paired at the price the swap paid");
    assert_eq!(l.vault().owed[6], 999_900_000 - 2 * amount);

    let (pa, pb) = (balance(&l.p.svm, &k.vault_a), balance(&l.p.svm, &k.vault_b));
    let l1 = l.full_liquidity();
    assert!(l1 > 0);
    // Griefing and mistakes first; none of them moves anything.
    assert_eq!(custom(&l.lp_add(0)), Some(ZERO_AMOUNT));
    assert!(l.lp_add(l1 * 2).is_err(), "more than the accounts hold is refused by the pool program");
    assert_eq!(l.lp_balances(), (a, b));

    let r = l.lp_add(l1);
    if let Err(e) = &r {
        panic!("lp_add: {:?}\n{:#?}", e.err, e.meta.logs);
    }
    println!("lp_add: {} compute units", r.unwrap().compute_units_consumed);
    let (a2, b2) = l.lp_balances();
    let (da, db) = (balance(&l.p.svm, &k.vault_a) - pa, balance(&l.p.svm, &k.vault_b) - pb);
    assert_eq!((a - a2, b - b2), (da, db), "what left the lp accounts went into the pool");
    assert!(a2 <= a / 100_000, "SHARP left over: {a2} of {a}");
    assert!(b2 <= b / 40, "SOL left over: {b2} of {b}"); // the swap paid 1% over the pool price
    assert_eq!(l.lp_position(), (0, 0, 0, l1), "all of it permanently locked");
    assert_eq!(l.vault().lp_liquidity, l1);

    // A later add to the already locked position is locked too.
    l.lp_crank(amount).expect("second lp crank");
    let l2 = l.full_liquidity();
    l.lp_add(l2).expect("second lp_add");
    let (_, unlocked, vested, locked) = l.lp_position();
    assert_eq!((unlocked, vested, locked), (0, 0, l1 + l2));
    assert_eq!(l.vault().lp_liquidity, l1 + l2);

    // Nothing can be taken out of the locked position: remove_all_liquidity signed by
    // anyone but the lp address is refused, and the lp address signs no such call.
    let thief = Keypair::new();
    l.p.svm.airdrop(&thief.pubkey(), SOL).unwrap();
    let lk = pool_keys(&l.sharp(), &l.lp_nft.pubkey());
    let mut d = vec![10, 51, 61, 35, 112, 105, 24, 85];
    d.extend_from_slice(&[0u8; 16]);
    let remove = Instruction::new_with_bytes(
        CP_AMM,
        &d,
        vec![
            AccountMeta::new_readonly(CP_AMM_AUTHORITY, false),
            AccountMeta::new(lk.pool, false),
            AccountMeta::new(lk.position, false),
            AccountMeta::new(ata(&l.trader.pubkey(), &l.sharp(), &TOK), false),
            AccountMeta::new(ata(&l.trader.pubkey(), &WSOL, &TOK), false),
            AccountMeta::new(lk.vault_a, false),
            AccountMeta::new(lk.vault_b, false),
            AccountMeta::new_readonly(l.sharp(), false),
            AccountMeta::new_readonly(WSOL, false),
            AccountMeta::new_readonly(lk.nft_account, false),
            AccountMeta::new_readonly(thief.pubkey(), true),
            AccountMeta::new_readonly(TOK, false),
            AccountMeta::new_readonly(TOK, false),
            AccountMeta::new_readonly(lk.event_authority, false),
            AccountMeta::new_readonly(CP_AMM, false),
        ],
    );
    assert!(send(&mut l.p.svm, &[remove], &[&thief]).is_err());
    assert_eq!(l.lp_position().3, l1 + l2);
}

#[test]
fn lp_add_refuses_positions_that_are_not_the_lp_addresses_own_in_this_pool() {
    let mut l = launch_lp(SOL / 5, 9_000);
    l.deposit(3 * SOL);
    l.lp_crank(SOL / 20).expect("lp crank");
    let liq = l.full_liquidity();
    let before = l.lp_balances();
    let sharp = l.sharp();
    let caller = Keypair::new();
    l.p.svm.airdrop(&caller.pubkey(), 10 * SOL).unwrap();

    // 1. The launch wallet's position (same pool, someone else's NFT).
    let ix = lp_add_ix(&caller.pubkey(), &sharp, &l.p.nft.pubkey(), liq);
    assert!(send(&mut l.p.svm, &[ix], &[&caller]).is_err());
    // 2. A stranger's fresh position in the same pool.
    let own = Keypair::new();
    let mut mk = lp_position_ix(&caller.pubkey(), &sharp, &own.pubkey());
    mk.accounts[0].pubkey = caller.pubkey();
    send(&mut l.p.svm, &[mk], &[&caller, &own]).expect("stranger position");
    let ix = lp_add_ix(&caller.pubkey(), &sharp, &own.pubkey(), liq);
    assert!(send(&mut l.p.svm, &[ix], &[&caller]).is_err());
    // 3. A position the lp address does own, but in another pool.
    let other = launch_token(&mut l.p.svm, &l.p.josh);
    let (nft2, nft3) = (Keypair::new(), Keypair::new());
    let (ixs, _) = pool_ixs(&l.p.josh.pubkey(), &other.pubkey(), &nft2.pubkey(), SUPPLY, SOL, 100);
    send(&mut l.p.svm, &ixs, &[&l.p.josh, &nft2]).expect("other pool");
    let mut mk = lp_position_ix(&caller.pubkey(), &other.pubkey(), &nft3.pubkey());
    mk.accounts[0].pubkey = lp_pda(&sharp);
    send(&mut l.p.svm, &[mk], &[&caller, &nft3]).expect("lp-owned position in the other pool");
    let ix = lp_add_ix(&caller.pubkey(), &sharp, &nft3.pubkey(), liq);
    assert_eq!(custom(&send(&mut l.p.svm, &[ix], &[&caller])), Some(BAD_POSITION));
    let claim = claim_lp_fees_ix(&caller.pubkey(), &sharp, &nft3.pubkey());
    assert_eq!(custom(&send(&mut l.p.svm, &[claim], &[&caller])), Some(BAD_POSITION));
    // ... and with the other pool's accounts swapped in as well: the pool address is fixed.
    let mut ix = lp_add_ix(&caller.pubkey(), &sharp, &nft3.pubkey(), liq);
    let k2 = pool_keys(&other.pubkey(), &nft3.pubkey());
    let k1 = pool_keys(&sharp, &nft3.pubkey());
    for m in ix.accounts.iter_mut() {
        if m.pubkey == k1.pool {
            m.pubkey = k2.pool;
        }
    }
    assert!(send(&mut l.p.svm, &[ix], &[&caller]).is_err());
    // 4. Token accounts that are not the lp address's.
    let mut ix = lp_add_ix(&caller.pubkey(), &sharp, &l.lp_nft.pubkey(), liq);
    let lp_sharp = ata(&lp_pda(&sharp), &sharp, &TOK);
    for m in ix.accounts.iter_mut() {
        if m.pubkey == lp_sharp {
            m.pubkey = ata(&vault_pda(&sharp), &sharp, &TOK);
        }
    }
    assert!(send(&mut l.p.svm, &[ix], &[&caller]).is_err());

    assert_eq!(l.lp_balances(), before);
    assert_eq!(l.lp_position(), (0, 0, 0, 0));
    l.lp_add(liq).expect("the real one still works");
}

#[test]
fn lp_add_waits_while_the_pool_price_is_away_from_the_reference() {
    // Pushed up: someone buys right before the add.
    let mut l = launch_lp(SOL / 5, 9_000);
    l.deposit(3 * SOL);
    l.lp_crank(SOL / 20).expect("lp crank");
    l.pump(SOL);
    let liq = l.full_liquidity();
    assert_eq!(custom(&l.lp_add(liq)), Some(POOL_PRICE_OFF));
    // The same price is also too poor for a swap, so no crank helps the pusher either.
    assert!(l.lp_crank(SOL / 20).is_err());
    // They sell back: the price returns and the add goes through.
    let held = balance(&l.p.svm, &ata(&l.trader.pubkey(), &l.sharp(), &TOK));
    l.dump(held);
    let liq = l.full_liquidity();
    l.lp_add(liq).expect("add after the price came back");

    // Pushed down: a holder sells right before the add.
    let mut l = launch_lp(SOL, 6_500);
    l.deposit(3 * SOL);
    l.lp_crank(SOL / 20).expect("lp crank");
    let held = balance(&l.p.svm, &ata(&l.trader.pubkey(), &l.sharp(), &TOK));
    l.dump(held);
    let liq = l.full_liquidity();
    assert_eq!(custom(&l.lp_add(liq)), Some(POOL_PRICE_OFF));
    // If the price simply stays there, the band loosens by 0.5% an hour.
    wait(&mut l.p.svm, 40 * 3600);
    l.lp_add(liq).expect("add once the band has loosened");
    assert_eq!(l.lp_position().3, liq);
}

#[test]
fn lp_position_fees_go_to_the_vault_and_the_caller_gets_the_rent_back() {
    let mut l = launch_lp(SOL, 6_500);
    let sharp = l.sharp();
    let vault = vault_pda(&sharp);
    l.deposit(3 * SOL);
    for _ in 0..4 {
        l.lp_crank(SOL / 10).expect("lp crank");
        let liq = l.full_liquidity();
        l.lp_add(liq).expect("lp_add");
    }
    l.p.trade(2 * SOL);
    let caller = Keypair::new();
    l.p.svm.airdrop(&caller.pubkey(), SOL).unwrap();
    let (vault_before, lp_before, owed_before) = (lamports(&l.p.svm, &vault), l.lp_balances(), l.vault().owed);
    let r = send(&mut l.p.svm, &[claim_lp_fees_ix(&caller.pubkey(), &sharp, &l.lp_nft.pubkey())], &[&caller]);
    if let Err(e) = &r {
        panic!("claim_lp_fees: {:?}\n{:#?}", e.err, e.meta.logs);
    }
    println!("claim_lp_fees: {} compute units", r.unwrap().compute_units_consumed);
    let got = lamports(&l.p.svm, &vault) - vault_before;
    println!("lp position fees to the vault: {got} lamports");
    // The position is about 7% of the pool; two 2 SOL trades at 1% with 80% to LPs.
    assert!(got > 1_000_000 && got < 4_000_000, "vault received {got}");
    assert!(SOL - lamports(&l.p.svm, &caller.pubkey()) <= 10_000, "caller paid the transaction fee only");
    assert!(l.p.svm.get_account(&fee_pda(&sharp)).map(|a| a.lamports == 0).unwrap_or(true), "temporary account closed");
    assert_eq!(l.lp_balances(), lp_before, "no fee is paid in SHARP and nothing else moved");
    assert_eq!(l.lp_position().0, 0);
    // The fees are plain vault SOL now: the next crank splits them by the same thirds.
    assert_eq!(l.vault().owed, owed_before);
    let spendable = lamports(&l.p.svm, &vault) - l.p.svm.minimum_balance_for_rent_exemption(l.p.svm.get_account(&vault).unwrap().data.len());
    let planned = plan(owed_before, 3333, 3333, spendable);
    assert_eq!(planned[6] - owed_before[6], (got as u128 * 3333 / 10_000) as u64);
    // Claiming again with nothing new is harmless.
    let again = Keypair::new();
    l.p.svm.airdrop(&again.pubkey(), SOL).unwrap();
    send(&mut l.p.svm, &[claim_lp_fees_ix(&again.pubkey(), &sharp, &l.lp_nft.pubkey())], &[&again]).expect("empty claim");
    assert_eq!(lamports(&l.p.svm, &vault) - vault_before, got);
    // The launch wallet's position cannot be claimed through the vault.
    let ix = claim_lp_fees_ix(&again.pubkey(), &sharp, &l.p.nft.pubkey());
    assert!(send(&mut l.p.svm, &[ix], &[&again]).is_err());
}

#[test]
fn redeem_pays_nothing_from_the_lp_address() {
    let mut l = launch_lp(SOL / 5, 9_000);
    let sharp = l.sharp();
    l.deposit(3 * SOL);
    l.lp_crank(SOL / 20).expect("lp crank");
    let liq = l.full_liquidity();
    l.lp_add(liq / 2).expect("partial add");
    let (waiting, position) = (l.lp_balances(), l.lp_position());
    assert!(waiting.0 > 0 && waiting.1 > 0);
    // SHARP delivered to the vault's own account instead does not count for this slot.
    let wrong = ata(&vault_pda(&sharp), &sharp, &TOK);
    assert!(l.lp_crank_to(SOL / 20, wrong).is_err());

    let t = l.trader.pubkey();
    let held = balance(&l.p.svm, &ata(&t, &sharp, &TOK));
    let vault = vault_pda(&sharp);
    let rent = l.p.svm.minimum_balance_for_rent_exemption(l.p.svm.get_account(&vault).unwrap().data.len());
    let pending = lamports(&l.p.svm, &vault) - rent;
    let supply = u64::from_le_bytes(l.p.svm.get_account(&sharp).unwrap().data[36..44].try_into().unwrap());
    let ixs = redeem_ixs(&t, &sharp, &l.mints, &l.programs, held, 0);
    let trader = l.trader.insecure_clone();
    send(&mut l.p.svm, &ixs, &[&trader]).expect("redeem");
    // Paid: that share of the vault's own SOL, less the 1.5% haircut. Nothing else.
    let paid = pending - (lamports(&l.p.svm, &vault) - rent);
    let share = (pending as u128 * held as u128 / supply as u128) as u64;
    assert_eq!(paid, (share as u128 * 9_850 / 10_000) as u64);
    assert_eq!(l.lp_balances(), waiting);
    assert_eq!(l.lp_position(), position);
    assert_eq!(lamports(&l.p.svm, &lp_pda(&sharp)), 0);
}
