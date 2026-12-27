"""AuxPoW for one chain or two chains with distinct Namecoin slots."""
import struct

MAGIC = bytes.fromhex("fabe6d6d")
NMC_ID = 1
BDLXS_ID = 0x2042  # experimental regtest only


class Tree:
    """Nonce 0. For a tree of size two, the chain ID's low bit selects its slot."""

    def __init__(self, leaves, digest):
        if not 1 <= len(leaves) <= 2:
            raise ValueError("Expected one or two auxiliary chains")
        self.paths = {}
        roots = [None] * len(leaves)
        for chain, value in leaves.items():
            index = chain % len(roots)
            if roots[index] is not None or len(value) != 32:
                raise ValueError("Conflicting chain slots or incorrect hash length")
            roots[index] = value
            self.paths[chain] = index
        self.roots = roots
        root = roots[0] if len(roots) == 1 else digest(roots[0] + roots[1])
        self.commitment = MAGIC + root[::-1] + struct.pack("<II", len(roots), 0)

    def proof(self, chain, header, stripped, branch, compact):
        # Legacy CMerkleTx hashBlock and index, then the auxiliary Merkle path.
        index = self.paths[chain]
        path = b"\x00" if len(self.roots) == 1 else b"\x01" + self.roots[1 - index]
        return (stripped + bytes(32) + compact(len(branch)) + b"".join(branch)
                + bytes(4) + path + struct.pack("<I", index) + header)
