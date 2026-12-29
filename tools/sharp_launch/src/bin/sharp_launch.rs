//! Signs the SHARP v2 launch transactions and prints them as base64 for the shell
//! scripts to send. Reads keypair files itself; never prints a secret.
//!
//! Usage: sharp_launch <command> <args...>   (see launch/*.sh for each call)

use {
    anchor_lang::{solana_program::{instruction::Instruction, pubkey::Pubkey}, AccountDeserialize},
    base64::Engine,
    sharp_launch::*,
    solana_keypair::{read_keypair_file, Keypair},
    solana_message::{v0, AddressLookupTableAccount, Message, VersionedMessage},
    solana_signer::Signer,
    solana_transaction::versioned::VersionedTransaction,
    std::{env, process::exit},
};

fn die(msg: impl AsRef<str>) -> ! {
    eprintln!("sharp_launch: {}", msg.as_ref());
    exit(1)
}
fn key(s: &str) -> Pubkey {
    s.parse().unwrap_or_else(|_| die(format!("bad address: {s}")))
}
fn num<T: std::str::FromStr>(s: &str) -> T {
    s.parse().unwrap_or_else(|_| die(format!("bad number: {s}")))
}
fn keypair(path: &str) -> Keypair {
    read_keypair_file(path).unwrap_or_else(|_| die(format!("cannot read keypair file {path}")))
}
fn b64(s: &str) -> Vec<u8> {
    base64::engine::general_purpose::STANDARD.decode(s.trim()).unwrap_or_else(|_| die("bad base64"))
}
fn five(s: &str) -> [Pubkey; 5] {
    let v: Vec<Pubkey> = s.split(',').map(key).collect();
    v.try_into().unwrap_or_else(|_| die("need exactly five addresses"))
}
fn blockhash(s: &str) -> solana_hash::Hash {
    s.parse().unwrap_or_else(|_| die("bad blockhash"))
}

/// Sign a legacy transaction, check its size, print base64.
fn emit(ixs: &[Instruction], signers: &[&Keypair], bh: &str) {
    let msg = Message::new_with_blockhash(ixs, Some(&signers[0].pubkey()), &blockhash(bh));
    let tx = VersionedTransaction::try_new(VersionedMessage::Legacy(msg), signers).unwrap_or_else(|e| die(format!("signing failed: {e}")));
    out(&tx);
}
fn out(tx: &VersionedTransaction) {
    let raw = bincode::serialize(tx).unwrap();
    if raw.len() > 1232 {
        die(format!("transaction is {} bytes, the limit is 1232", raw.len()));
    }
    println!("{}", base64::engine::general_purpose::STANDARD.encode(raw));
}
fn with_budget(units: u32, micro: u64, mut ixs: Vec<Instruction>) -> Vec<Instruction> {
    let mut all = vec![compute_limit(units)];
    if micro > 0 {
        all.push(compute_price(micro));
    }
    all.append(&mut ixs);
    all
}

fn main() {
    let a: Vec<String> = env::args().skip(1).collect();
    let need = |n: usize| {
        if a.len() != n + 1 {
            die(format!("{} takes {n} arguments, got {}", a[0], a.len() - 1));
        }
    };
    let fee: u64 = env::var("PRIORITY_MICRO_LAMPORTS").ok().map(|s| num(&s)).unwrap_or(0);
    match a.first().map(String::as_str).unwrap_or("") {
        // addresses <sharp> <mints> <programs> [nft]
        "addresses" => {
            if a.len() < 4 {
                die("addresses <sharp> <mints> <programs> [nft]");
            }
            let (sharp, mints, programs) = (key(&a[1]), five(&a[2]), five(&a[3]));
            let vault = vault_pda(&sharp);
            println!("PROGRAM_ID={}", sharp_vault::id());
            println!("VAULT={vault}");
            println!("VAULT_WSOL={}", ata(&vault, &WSOL, &TOK));
            println!("VAULT_SHARP={}", ata(&vault, &sharp, &TOK));
            for i in 0..5 {
                println!("VAULT_LEG{i}={}", ata(&vault, &mints[i], &programs[i]));
            }
            println!("METADATA={}", metadata_pda(&sharp));
            let lp = lp_pda(&sharp);
            println!("LP={lp}");
            println!("LP_SHARP={}", ata(&lp, &sharp, &TOK));
            println!("LP_WSOL={}", ata(&lp, &WSOL, &TOK));
            println!("LOOKUP_ADDRESSES={}", vault_addresses(&sharp, &mints, &programs).iter().map(|k| k.to_string()).collect::<Vec<_>>().join(","));
            if let Some(nft) = a.get(4) {
                let k = pool_keys(&sharp, &key(nft));
                println!("POOL={}", k.pool);
                println!("POSITION={}", k.position);
                println!("POSITION_NFT_ACCOUNT={}", k.nft_account);
                println!("POOL_SHARP_VAULT={}", k.vault_a);
                println!("POOL_SOL_VAULT={}", k.vault_b);
            }
        }
        // token <payer.json> <mint.json> <blockhash> <name> <symbol> <uri> <decimals> <supply_raw> <mint_rent>
        "token" => {
            need(9);
            let (payer, mint) = (keypair(&a[1]), keypair(&a[2]));
            let ixs = token_ixs(&payer.pubkey(), &mint.pubkey(), &a[4], &a[5], &a[6], num(&a[7]), num(&a[8]), num(&a[9]));
            emit(&with_budget(200_000, fee, ixs), &[&payer, &mint], &a[3]);
        }
        // check-token <mint_owner> <mint_data_b64> <metadata_owner> <metadata_data_b64> <name> <symbol> <uri> <decimals> <supply_raw>
        "check-token" => {
            need(9);
            // After launch, burns and redeems lower the supply. ALLOW_BURNED=1 accepts
            // any supply at or under the minted amount (it can never go up).
            let mint_data = b64(&a[2]);
            let minted: u64 = num(&a[9]);
            let live = if mint_data.len() >= 44 { u64::from_le_bytes(mint_data[36..44].try_into().unwrap()) } else { 0 };
            let want = if std::env::var("ALLOW_BURNED").is_ok() && live <= minted { live } else { minted };
            let mut bad = check_mint(&key(&a[1]), &mint_data, want, num(&a[8]));
            if key(&a[3]) != METAPLEX {
                bad.push("metadata account is not owned by Metaplex".into());
            }
            bad.extend(check_metadata(&b64(&a[4]), &a[5], &a[6], &a[7]));
            if bad.is_empty() {
                println!("PASS plain SPL Token mint (no extensions, so no transfer fee or hook)");
                println!("PASS mint authority: none");
                println!("PASS freeze authority: none");
                if live < minted {
                    println!("PASS supply {} base units ({} minted, {} burned since), {} decimals", live, minted, minted - live, a[8]);
                } else {
                    println!("PASS supply fixed at {} base units, {} decimals", a[9], a[8]);
                }
                println!("PASS metadata immutable: {} / {} / {}", a[5], a[6], a[7]);
            } else {
                for b in bad {
                    println!("FAIL {b}");
                }
                exit(1);
            }
        }
        // init <payer.json> <mint.json> <blockhash> <mints> <programs> <rates> <burn_bps> <lp_bps> <redeem_fee_bps>
        "init" => {
            need(9);
            let (payer, mint) = (keypair(&a[1]), keypair(&a[2]));
            let rates: Vec<u128> = a[6].split(',').map(|s| num(s)).collect();
            let rates: [u128; 7] = rates.try_into().unwrap_or_else(|_| die("need seven rates"));
            let ixs = init_ixs(&payer.pubkey(), &mint.pubkey(), &five(&a[4]), &five(&a[5]), rates, num(&a[7]), num(&a[8]), num(&a[9]));
            emit(&with_budget(400_000, fee, ixs), &[&payer, &mint], &a[3]);
        }
        // lp-accounts <payer.json> <blockhash> <sharp>
        "lp-accounts" => {
            need(3);
            let payer = keypair(&a[1]);
            emit(&with_budget(100_000, fee, lp_account_ixs(&payer.pubkey(), &key(&a[3]))), &[&payer], &a[2]);
        }
        // lp-position <payer.json> <nft.json> <blockhash> <sharp>
        "lp-position" => {
            need(4);
            let (payer, nft) = (keypair(&a[1]), keypair(&a[2]));
            let ix = lp_position_ix(&payer.pubkey(), &key(&a[4]), &nft.pubkey());
            emit(&with_budget(200_000, fee, vec![ix]), &[&payer, &nft], &a[3]);
        }
        // owner-of <token_account_data_b64>: the wallet or address that holds a token account
        "owner-of" => {
            need(1);
            let d = b64(&a[1]);
            if d.len() < 64 {
                die("not a token account");
            }
            println!("{}", Pubkey::new_from_array(d[32..64].try_into().unwrap()));
        }
        // lp-liquidity <pool_data_b64> <sharp_raw> <lamports>
        "lp-liquidity" => {
            need(3);
            let p = parse_pool_sqrt_price(&b64(&a[1])).unwrap_or_else(|| die("not a pool account"));
            println!("{}", liquidity_for(p, num(&a[2]), num(&a[3])));
        }
        // lp-add <caller.json> <blockhash> <sharp> <lp_nft> <liquidity>
        "lp-add" => {
            need(5);
            let payer = keypair(&a[1]);
            let ix = lp_add_ix(&payer.pubkey(), &key(&a[3]), &key(&a[4]), num(&a[5]));
            emit(&with_budget(300_000, fee, vec![ix]), &[&payer], &a[2]);
        }
        // lp-claim <caller.json> <blockhash> <sharp> <lp_nft>
        "lp-claim" => {
            need(4);
            let payer = keypair(&a[1]);
            let ix = claim_lp_fees_ix(&payer.pubkey(), &key(&a[3]), &key(&a[4]));
            emit(&with_budget(300_000, fee, vec![ix]), &[&payer], &a[2]);
        }
        // vault <vault_data_b64> <vault_lamports> <vault_rent>
        "vault" => {
            need(3);
            let v = sharp_vault::Vault::try_deserialize(&mut &b64(&a[1])[..]).unwrap_or_else(|_| die("not a vault account"));
            let spendable = num::<u64>(&a[2]).saturating_sub(num(&a[3]));
            let owed = plan(v.owed, v.burn_bps, v.lp_bps, spendable);
            println!("SHARP_MINT={}", v.sharp_mint);
            println!("BURN_BPS={}", v.burn_bps);
            println!("LP_BPS={}", v.lp_bps);
            println!("LP_LIQUIDITY={}", v.lp_liquidity);
            println!("POOL={}", v.pool);
            println!("REDEEM_FEE_BPS={}", v.redeem_fee_bps);
            println!("BURNED={}", v.burned);
            println!("SPENDABLE={spendable}");
            println!("MIN_SWAP={}", sharp_vault::MIN_LEG_LAMPORTS);
            for i in 0..7 {
                println!("OWED{i}={}", owed[i]);
                println!("REF_RATE{i}={}", v.ref_rate[i]);
            }
            println!("MINTS={}", v.mints.iter().map(|k| k.to_string()).collect::<Vec<_>>().join(","));
            println!("PROGRAMS={}", v.token_programs.iter().map(|k| k.to_string()).collect::<Vec<_>>().join(","));
        }
        // pool <payer.json> <nft.json> <blockhash> <sharp> <sharp_raw> <lamports> <fee_bps>
        "pool" => {
            need(7);
            let (payer, nft) = (keypair(&a[1]), keypair(&a[2]));
            let (ixs, _) = pool_ixs(&payer.pubkey(), &key(&a[4]), &nft.pubkey(), num(&a[5]), num(&a[6]), num(&a[7]));
            emit(&with_budget(400_000, fee, ixs), &[&payer, &nft], &a[3]);
        }
        // position <position_data_b64>
        "position" => {
            need(1);
            let (fee_b, unlocked, vested, locked) = parse_position(&b64(&a[1])).unwrap_or_else(|| die("not a position account"));
            println!("FEE_SOL_PENDING_AT_LAST_UPDATE={fee_b}");
            println!("UNLOCKED={unlocked}");
            println!("VESTED={vested}");
            println!("LOCKED={locked}");
        }
        // lock <payer.json> <blockhash> <sharp> <nft> <position_data_b64>
        "lock" => {
            need(5);
            let payer = keypair(&a[1]);
            let (_, unlocked, ..) = parse_position(&b64(&a[5])).unwrap_or_else(|| die("not a position account"));
            if unlocked == 0 {
                die("nothing unlocked to lock");
            }
            let ix = lock_ix(&payer.pubkey(), &key(&a[3]), &key(&a[4]), unlocked);
            emit(&with_budget(200_000, fee, vec![ix]), &[&payer], &a[2]);
        }
        // collect <payer.json> <blockhash> <sharp> <nft>
        "collect" => {
            need(4);
            let payer = keypair(&a[1]);
            let ixs = collect_ixs(&payer.pubkey(), &key(&a[3]), &key(&a[4]));
            emit(&with_budget(300_000, fee, ixs), &[&payer], &a[2]);
        }
        // redeem <holder.json> <blockhash> <sharp> <mints> <programs> <amount_units> [skip_mask]
        "redeem" => {
            need(6);
            let payer = keypair(&a[1]);
            let skip: u8 = a.get(7).map(|s| num(s)).unwrap_or(0);
            let ixs = redeem_ixs(&payer.pubkey(), &key(&a[3]), &five(&a[4]), &five(&a[5]), num(&a[6]), skip);
            emit(&with_budget(400_000, fee, ixs), &[&payer], &a[2]);
        }
        // crank <cranker.json> <blockhash> <sharp> <mints> <programs> <slot> <amount_in> <min_out> <jupiter.json> <tables.json>
        // tables.json: { "<table address>": "<account data base64>", ... }
        "crank" => {
            need(10);
            let cranker = keypair(&a[1]);
            let read = |p: &str| -> serde_json::Value {
                serde_json::from_str(&std::fs::read_to_string(p).unwrap_or_else(|_| die(format!("cannot read {p}")))).unwrap_or_else(|_| die(format!("{p} is not json")))
            };
            let jup = read(&a[9]);
            let (program, metas, data, wanted) = parse_jupiter_swap(&jup).unwrap_or_else(|e| die(e));
            if program != sharp_vault::SWAP_PROGRAM_ID {
                die("the swap instruction is not for the Jupiter program the vault accepts");
            }
            let tables = read(&a[10]);
            let mut lookups = vec![];
            for (k, v) in tables.as_object().unwrap_or_else(|| die("tables.json must be an object")) {
                lookups.push(AddressLookupTableAccount { key: key(k), addresses: parse_alt(&b64(v.as_str().unwrap_or(""))) });
            }
            for w in &wanted {
                if !lookups.iter().any(|l| l.key == *w) {
                    die(format!("lookup table {w} missing from tables.json"));
                }
            }
            let mut ixs = with_budget(num(&env::var("CRANK_COMPUTE_UNITS").unwrap_or("1400000".into())), fee, parse_jupiter_setup(&jup, &cranker.pubkey()));
            ixs.push(crank_ix(&cranker.pubkey(), &key(&a[3]), &five(&a[4]), &five(&a[5]), num(&a[6]), num(&a[7]), num(&a[8]), &program, &metas, data));
            let msg = v0::Message::try_compile(&cranker.pubkey(), &ixs, &lookups, blockhash(&a[2])).unwrap_or_else(|e| die(format!("cannot build the transaction: {e}")));
            let locks = msg.account_keys.len() + msg.address_table_lookups.iter().map(|l| l.writable_indexes.len() + l.readonly_indexes.len()).sum::<usize>();
            eprintln!("accounts in the transaction: {locks} (the network limit is 64)");
            if locks > 64 {
                die("too many accounts for one transaction; lower JUP_MAX_ACCOUNTS and try again");
            }
            let tx = VersionedTransaction::try_new(VersionedMessage::V0(msg), &[&cranker]).unwrap_or_else(|e| die(format!("signing failed: {e}")));
            out(&tx);
        }
        // ata <wallet> <mint> <token program>
        "ata" => {
            need(3);
            println!("{}", ata(&key(&a[1]), &key(&a[2]), &key(&a[3])));
        }
        // metadata <mint>
        "metadata" => {
            need(1);
            println!("{}", metadata_pda(&key(&a[1])));
        }
        // rate <in_lamports> <out_units>
        "rate" => {
            need(2);
            println!("{}", rate_from_quote(num(&a[1]), num(&a[2])));
        }
        _ => die("commands: addresses token check-token init lp-accounts lp-position lp-liquidity lp-add lp-claim vault pool position lock collect redeem crank ata metadata rate"),
    }
}
