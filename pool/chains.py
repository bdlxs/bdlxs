"""Validate the Stratum backend before accepting work from a miner."""

CLIENTS = {
    "BTC": "/Satoshi:",
    "BCH": "/Bitcoin Cash Node:",
    "XEC": "/Bitcoin ABC:",
    "DGB": "/DigiByte:",
    "NMC": "/Satoshi:",
    "PPC": "/Satoshi:",
    "LCC": "/LitecoinCashCore:",
}


def target_for(bits):
    encoded = int(bits, 16)
    exponent = encoded >> 24
    if not 3 <= exponent <= 33 or not 0 < (encoded & 0xffffff) < 0x800000:
        raise ValueError("Invalid block target")
    return (encoded & 0xffffff) << (8 * (exponent - 3))


def validate_template(t, symbol, network):
    if symbol == "LCC":
        if network == "main" and t["height"] <= 1371111:
            raise ValueError("Before Litecoin Cash SHA256d activation")
        if t["version"] & 0x00ff0000:
            raise ValueError("Litecoin Cash template is not SHA256d")
    if symbol == "DGB" and t.get("pow_algo") != "sha256d":
        raise ValueError("DigiByte requires -algo=sha256d")
    if symbol == "NMC" and t["version"] >> 16 != 1:
        raise ValueError("Unexpected Namecoin chain ID")
    if symbol == "PPC":
        # Peercoin v3 does not carry the legacy transaction timestamp.
        t["coinbase_version"] = 3
        t["empty_signature"] = True
    if symbol != "XEC":
        return
    if "minerfund" not in t:
        raise ValueError("Bitcoin ABC requires -simplegbt=1")
    mandatory = []
    for key in ("minerfund", "stakingrewards"):
        entry = t.get(key)
        if not entry:
            if network == "main":
                raise ValueError("Missing mandatory eCash payment: " + key)
            continue
        amount = entry["amount"]
        script = bytes.fromhex(entry["script"])
        if type(amount) is not int or amount <= 0 or not script:
            raise ValueError("Invalid eCash payment")
        mandatory.append((amount, script))
    t["required_outputs"] = mandatory
    if "rtt" in t:
        t["target"] = f'{min(int(t["target"], 16), target_for(t["rtt"]["nexttarget"])):064x}'


def payout_script(symbol, address, result, network):
    if not result.get("isvalid"):
        raise ValueError("Invalid payout address")
    if symbol in ("BCH", "XEC"):
        prefix = {
            ("BCH", "main"): "bitcoincash:", ("BCH", "regtest"): "bchreg:",
            ("XEC", "main"): "ecash:", ("XEC", "regtest"): "ecregtest:",
        }[symbol, network]
        if not address.lower().startswith(prefix) or result.get("istokenaware"):
            raise ValueError("Use a prefixed address for the selected network")
    return bytes.fromhex(result["scriptPubKey"])
