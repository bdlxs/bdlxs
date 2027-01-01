"""Contrôle local en lecture seule des écoutes BXL sous Linux, sans requête réseau."""
import ipaddress
import pathlib
import sys


def exposed(path):
    for line in path.read_text().splitlines()[1:]:
        fields = line.split()
        host, port = fields[1].split(":")
        if fields[3] != "0A" or int(port, 16) not in (39736, 39737, 39738, 39739):
            continue
        raw = bytes.fromhex(host)
        if sys.byteorder == "little":
            raw = b"".join(raw[i:i + 4][::-1] for i in range(0, len(raw), 4))
        ip = ipaddress.ip_address(raw)
        yield int(port, 16), ip


def main():
    seen = set()
    failed = False
    for name in ("/proc/net/tcp", "/proc/net/tcp6"):
        path = pathlib.Path(name)
        if not path.exists():
            continue
        for port, ip in exposed(path):
            seen.add(port)
            if not ip.is_loopback:
                print(f"ALERTE : port interne {port} ouvert sur {ip}")
                failed = True
    if 39736 not in seen:
        print("RPC local absent ou invisible dans cet espace réseau.")
        return 2
    if not failed:
        print("Écoutes internes limitées à la boucle locale :", sorted(seen))
    return int(failed)


if __name__ == "__main__":
    sys.exit(main())
