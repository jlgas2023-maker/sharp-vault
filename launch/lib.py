#!/usr/bin/env python3
"""Read-only chain and Jupiter lookups for the launch scripts, plus `send`, which
submits a transaction that was already signed by tools/sharp_launch. Standard library only."""
import base64, json, os, sys, time, urllib.request

RPC = os.environ.get("RPC", "https://api.mainnet-beta.solana.com")
UA = {"Content-Type": "application/json", "User-Agent": "sharp-launch/1.0"}


def http(url, body=None):
    req = urllib.request.Request(url, data=json.dumps(body).encode() if body is not None else None, headers=UA if body is not None else {"User-Agent": UA["User-Agent"], "Accept": "application/json"})
    with urllib.request.urlopen(req, timeout=30) as r:
        return json.loads(r.read())


def rpc(method, params):
    out = http(RPC, {"jsonrpc": "2.0", "id": 1, "method": method, "params": params})
    if "error" in out:
        sys.exit(f"RPC {method} failed: {json.dumps(out['error'])[:600]}")
    return out["result"]


def acct(addr):
    v = rpc("getAccountInfo", [addr, {"encoding": "base64", "commitment": "confirmed"}])["value"]
    return None if v is None else (v["owner"], v["lamports"], v["data"][0])


def main():
    cmd, a = sys.argv[1], sys.argv[2:]
    if cmd == "blockhash":
        print(rpc("getLatestBlockhash", [{"commitment": "finalized"}])["value"]["blockhash"])
    elif cmd == "acct":  # -> OWNER LAMPORTS DATA_B64, or MISSING
        v = acct(a[0])
        print("MISSING" if v is None else f"{v[0]} {v[1]} {v[2] or '-'}")
    elif cmd == "genesis":
        print(rpc("getGenesisHash", []))
    elif cmd == "slot":
        print(rpc("getSlot", [{"commitment": "confirmed"}]))
    elif cmd == "now":  # the cluster's own clock (what the vault program sees), not this Mac's
        slot = rpc("getSlot", [{"commitment": "confirmed"}])
        try:  # a node that has not kept this block answers with an error
            t = rpc("getBlockTime", [slot])
        except SystemExit:
            t = None
        print(t or int(time.time()) - 30)
    elif cmd == "sig":  # signature of a signed base64 transaction, without sending it
        raw = base64.b64decode(a[0])[1:65]
        n, out = int.from_bytes(raw, "big"), ""
        while n:
            n, r = divmod(n, 58)
            out = "123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz"[r] + out
        print("1" * (len(raw) - len(raw.lstrip(b"\0"))) + out)
    elif cmd == "rent":
        print(rpc("getMinimumBalanceForRentExemption", [int(a[0])]))
    elif cmd == "balance":
        print(rpc("getBalance", [a[0], {"commitment": "confirmed"}])["value"])
    elif cmd == "token-balance":  # raw amount in a token account, 0 if it does not exist
        v = acct(a[0])
        print(0 if v is None else int.from_bytes(base64.b64decode(v[2])[64:72], "little"))
    elif cmd == "largest":  # top token accounts of a mint
        # A listing only, and the public RPC often rate-limits it: never stop the checks over it.
        try:
            for r in rpc("getTokenLargestAccounts", [a[0], {"commitment": "confirmed"}])["value"][:5]:
                print(r["address"], r["amount"])
        except (Exception, SystemExit) as e:
            print(f"(holder list not available right now: {str(e)[:80]})")
    elif cmd == "send":  # signed base64 transaction -> signature, waits until confirmed
        sig = rpc("sendTransaction", [a[0], {"encoding": "base64", "preflightCommitment": "confirmed", "maxRetries": 5}])
        print(f"sent {sig}", file=sys.stderr)
        for _ in range(45):
            time.sleep(2)
            st = rpc("getSignatureStatuses", [[sig]])["value"][0]
            if st and st.get("err"):
                sys.exit(f"transaction FAILED on chain: {st['err']}")
            if st and st.get("confirmationStatus") in ("confirmed", "finalized"):
                print(sig)
                return
        sys.exit(f"not confirmed after 90s, check {sig} in an explorer before running anything again")
    elif cmd == "uri":  # the metadata address must serve the right json before it is made permanent
        try:
            j = http(a[0])
        except Exception as e:
            sys.exit(f"{a[0]} is not serving json yet ({e})")
        if j.get("symbol") != a[1] or j.get("name") != a[2] or not j.get("image"):
            sys.exit(f"{a[0]} does not match: name/symbol/image = {j.get('name')}/{j.get('symbol')}/{j.get('image')}")
        print("metadata json is live:", j["name"], j["symbol"], j["image"])
    elif cmd == "quote":  # IN OUT AMOUNT FILE -> writes the quote, prints: outAmount minOut impact route
        api, mx, slip = os.environ["JUP_API"], os.environ.get("JUP_MAX_ACCOUNTS", "30"), os.environ.get("JUP_SLIPPAGE_BPS", "100")
        try:  # Jupiter answers HTTP 400 for a token or pool it does not list (yet)
            q = http(f"{api}/quote?inputMint={a[0]}&outputMint={a[1]}&amount={a[2]}&slippageBps={slip}&maxAccounts={mx}&swapMode=ExactIn")
        except Exception as e:
            sys.exit(f"no quote for {a[1]}: {e}")
        if "outAmount" not in q:
            sys.exit(f"no quote: {json.dumps(q)[:300]}")
        json.dump(q, open(a[3], "w"))
        route = "+".join(r["swapInfo"]["label"].replace(" ", "") for r in q["routePlan"])
        print(q["outAmount"], q["otherAmountThreshold"], q.get("priceImpactPct", "0")[:8], route)
    elif cmd == "swap-ix":  # QUOTE_FILE USER DEST_TOKEN_ACCOUNT OUT_FILE
        body = {
            "quoteResponse": json.load(open(a[0])),
            "userPublicKey": a[1],
            "destinationTokenAccount": a[2],
            "wrapAndUnwrapSol": False,
            "useSharedAccounts": False,
            "dynamicComputeUnitLimit": False,
        }
        try:
            s = http(os.environ["JUP_API"] + "/swap-instructions", body)
        except Exception as e:
            sys.exit(f"no swap instruction: {e}")
        if "swapInstruction" not in s:
            sys.exit(f"no swap instruction: {json.dumps(s)[:300]}")
        json.dump(s, open(a[3], "w"))
    elif cmd == "tables":  # JUP_FILE OUT_FILE [EXTRA_TABLE] -> { table: data_b64 }
        want = list(json.load(open(a[0])).get("addressLookupTableAddresses", []))
        if len(a) > 2 and a[2]:
            want.append(a[2])
        out = {}
        if want:
            vals = rpc("getMultipleAccounts", [want, {"encoding": "base64", "commitment": "confirmed"}])["value"]
            for k, v in zip(want, vals):
                if v is None:
                    sys.exit(f"lookup table {k} not found")
                out[k] = v["data"][0]
        json.dump(out, open(a[1], "w"))
    elif cmd == "tables-many":  # OUT_FILE EXTRA_TABLE_OR_EMPTY JUP_FILE... -> { table: data_b64 } for all of them
        want = [a[1]] if a[1] else []
        for f in a[2:]:
            for t in json.load(open(f)).get("addressLookupTableAddresses", []):
                if t not in want:
                    want.append(t)
        out = {}
        if want:
            vals = rpc("getMultipleAccounts", [want, {"encoding": "base64", "commitment": "confirmed"}])["value"]
            for k, v in zip(want, vals):
                if v is None:
                    sys.exit(f"lookup table {k} not found")
                out[k] = v["data"][0]
        json.dump(out, open(a[0], "w"))
    elif cmd == "table-missing":  # TABLE ADDR,ADDR,... -> those of the addresses the table does not hold yet, comma separated
        v = acct(a[0])
        if v is None or v[0] != "AddressLookupTab1e1111111111111111111111111":
            sys.exit(f"{a[0]} is not a lookup table on this cluster")
        data = base64.b64decode(v[2])[56:]
        have = {data[i : i + 32] for i in range(0, len(data), 32)}
        abc = "123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz"

        def raw(s):
            n = 0
            for c in s:
                n = n * 58 + abc.index(c)
            return n.to_bytes(32, "big")

        print(",".join(x for x in a[1].split(",") if raw(x) not in have))
    elif cmd == "simulate":  # TX_B64 [ACCOUNT] -> runs it on the node WITHOUT sending it; prints ACCOUNT's lamports afterwards
        cfg = {"encoding": "base64", "sigVerify": False, "replaceRecentBlockhash": True, "commitment": "confirmed"}
        if len(a) > 1:
            cfg["accounts"] = {"encoding": "base64", "addresses": [a[1]]}
        v = rpc("simulateTransaction", [a[0], cfg])["value"]
        if v.get("err"):
            print("\n".join((v.get("logs") or [])[-6:]), file=sys.stderr)
            sys.exit(f"would fail: {json.dumps(v['err'])[:200]}")
        if len(a) > 1:
            acc = (v.get("accounts") or [None])[0]
            if acc is None:
                sys.exit(f"{a[1]} not found")
            print(acc["lamports"])
        else:
            print(v.get("unitsConsumed", 0))
    elif cmd == "ref-out":  # MINT LAMPORTS -> UNITS SOURCE TOKEN_USD SOL_USD
        # What LAMPORTS of SOL is worth in MINT's base units at a price that does not
        # come from Jupiter: the deepest pool DexScreener lists, else GeckoTerminal.
        wsol = "So11111111111111111111111111111111111111112"
        v = acct(a[0])
        if v is None:
            sys.exit(f"{a[0]} not found")
        decimals = base64.b64decode(v[2])[44]

        def dexscreener(mint):
            pairs = http(f"https://api.dexscreener.com/tokens/v1/solana/{mint}")
            best = max(
                (p for p in pairs if p.get("baseToken", {}).get("address") == mint and p.get("priceUsd")),
                key=lambda p: float((p.get("liquidity") or {}).get("usd") or 0),
            )
            return float(best["priceUsd"])

        def gecko(mint):
            j = http(f"https://api.geckoterminal.com/api/v2/simple/networks/solana/token_price/{mint}")
            return float(j["data"]["attributes"]["token_prices"][mint])

        errors = []
        for name, fn in (("DexScreener", dexscreener), ("GeckoTerminal", gecko)):
            try:
                token, sol = fn(a[0]), fn(wsol)
                if token > 0 and sol > 0:
                    print(int(int(a[1]) / 1e9 * sol / token * 10**decimals), name, f"{token:.6g}", f"{sol:.6g}")
                    return
            except Exception as e:
                errors.append(f"{name}: {e}")
        sys.exit("no independent price: " + "; ".join(errors)[:400])
    elif cmd == "spread":  # A B C... -> largest gap between them in percent of the smallest
        v = [int(x) for x in a]
        if min(v) <= 0:
            sys.exit("a price is zero")
        print(f"{(max(v) - min(v)) * 100 / min(v):.3f}")
    else:
        sys.exit("unknown command")


if __name__ == "__main__":
    main()
