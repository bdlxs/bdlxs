# Run your own BDLXS pool

The solo pool pays the winning address directly. The optional fee is described below.
For a dedicated server, see the [isolated TLS profile](../deploy/README.fr.md).
A public operator can set `BDL_POOL_ID=nord-2` before starting the patched command-line node.
Choose 3–24 lowercase ASCII letters or digits, with optional internal hyphens. The identifier
is public and copyable. The default mark `/BXL:private/` does not identify a pool.
This mark does not hide reward addresses. The wallet GUI uses the same generic mark.

## At home, with the wallet

1. Open the wallet and wait for **Up to date**.
2. Open the **Mining** tab and click **Start my pool**.
3. Copy the server, port and username shown there into your miner.

Tick *Start it whenever the wallet opens* to have it start by itself. The first time, Windows asks whether to allow
connections: allow private networks. On Linux with a firewall, restrict TCP 39737 to your miners on a private LAN.

The pool stops when the window closes, so set a fallback server in your miner.

## At home, without a window

Replace 192.168.1.50 with the private LAN address of the PC. Get `monnaie`, in `bdlxs-node-linux.tar.gz`, from the
[latest release](https://github.com/bdlxs/bdlxs/releases/latest):

```sh
./monnaie --node --peer node.bdl-pool.com:29650 --stratum 192.168.1.50:39737
```

Wait for the chain to be downloaded: the pool hands out no work before that. In the miner:

| | |
|---|---|
| Server | the PC's address, such as `192.168.1.50` |
| Port | `39737` |
| Username | `BXL_ADDRESS.any_name` |
| Password | `x` |

`--diff N` sets the starting share difficulty (1024) and `--min-diff N` the lowest one (256).

### Follow new blocks with ZeroMQ

Add `--zmqpubhashblock tcp://127.0.0.1:28332` to the node command and have your pool software
subscribe to `hashblock`. Publication is off by default. Each message contains three frames:
`hashblock`, the 32-byte hash of the new active tip in display order, and a 4-byte little-endian
sequence starting at zero. If the sequence skips, query the node for the current tip.
Use `getzmqnotifications` to check the address and queue limit (1,000 per subscriber).

Bind to `127.0.0.1` or use a private network because ZeroMQ has no password or encryption here.

## Open to everyone

You need a machine that stays on: at home, or a rented server. Pick one way in.

**TLS.** Keep the unencrypted ports on loopback. Use the HAProxy example in
[deploy](../deploy/README.fr.md) with a certificate for your own host. Require miners to
verify the hostname and certificate. Plain Stratum V1 is only suitable inside a trusted network
or a protected tunnel.

**Through a relay, without showing your address.** A tunnel service or a small rented server receives the miners and
passes them to a second, local-only door:

```sh
./monnaie --node --only-peers --peer node.bdl-pool.com:29650 --stratum 192.168.1.50:39737 --stratum-relay 127.0.0.1:39747
```

Send the relay to `127.0.0.1:39747`, never to the first port: its visitors would count as machines of your home. The relay
must carry plain TCP. The nodes you call still see your address.

**Never open port 39736.** It controls the node.

Stratum V1 is not encrypted. Tell your miners who runs the pool, and suggest a fallback server.

## With a website

The program includes the site used by [bdl-pool.com](https://bdl-pool.com): network state, miners and block explorer. It is
a separate, read-only program with no access to any wallet. On the same machine as the node:

```sh
./monnaie web 127.0.0.1:39750 pool.example.com:39737
```

The last value is the address shown to miners. Open `http://127.0.0.1:39750` to check it, then put it behind HTTPS, for
example with [Caddy](https://caddyserver.com):

```
pool.example.com {
    reverse_proxy 127.0.0.1:39750 {
        header_up CF-Connecting-IP {remote_host}
    }
}
```

That header tells visitors apart to limit each one. Any HTTPS server you use must set it itself and never pass on the
one it received. A Cloudflare Tunnel already does this; it can carry the website, but not the miners.

The figures are also available as JSON: `/api/v1/status`, `/api/v1/blocks`, `/api/v1/block/HEIGHT_OR_HASH` and
`/api/v1/miner/ADDRESS`.

If you change the texts, edit the files in `site/` and rebuild. Please do not present your pool as bdl-pool.com.

## Processors (RandomX), from block 10,100

`--cpu-stratum IP:PORT` opens a second solo port, for XMRig (`xmrig -a rx/0 -o HOST:PORT -u BXL_ADDRESS.pc -p x`). Each
port has its own optional 2% fee, paid straight from the block: `BDL_POOL_FEE_ADDRESS` for SHA-256d, `BDL_CPU_FEE_ADDRESS`
for processors. Without them the miner gets everything.

## Keep it running (Linux)

`~/.config/systemd/user/bdlxs.service`, with `monnaie` in `~/bdlxs`:

```ini
[Unit]
Description=BDLXS node and pool

[Service]
WorkingDirectory=%h/bdlxs
ExecStart=%h/bdlxs/monnaie --node --peer node.bdl-pool.com:29650 --stratum 192.168.1.50:39737
Restart=always
RestartSec=10

[Install]
WantedBy=default.target
```

```sh
systemctl --user enable --now bdlxs
loginctl enable-linger
```

## One thing to watch

If a single pool finds most of the blocks, it can reverse recent payments. Several small pools are better for
everyone than one big one.
