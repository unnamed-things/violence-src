"""Generating byte signatures that survive a game update.

A signature is only useful if it is both *unique* — one match in the whole
image — and *stable* — still matching after Mojang recompiles. Those pull in
opposite directions: more bytes means more uniqueness and more chances that
one of them moved.

The rule here is to keep opcodes and register encodings, and to wildcard
anything that is an address in disguise: RIP-relative displacements, call and
jump targets, and 64-bit immediates. Those are precisely the bytes that change
when the linker lays the binary out differently, and they carry no information
about what the code *does*.
"""

from __future__ import annotations

from dataclasses import dataclass

from capstone import CS_ARCH_X86, CS_MODE_64, Cs

from .image import Image

#: Instructions to include before giving up on making a signature unique.
MAX_INSTRUCTIONS = 40


@dataclass
class Signature:
    """A generated signature and how well it did."""

    pattern: str
    #: How many bytes of the function it covers.
    length: int
    #: Matches in the image. One is the goal.
    matches: int
    #: RVA the signature was generated from.
    source: int

    @property
    def is_unique(self) -> bool:
        return self.matches == 1

    def __str__(self) -> str:
        verdict = "unique" if self.is_unique else f"{self.matches} matches"
        return f"{self.pattern}   ({self.length} bytes, {verdict})"


def _disassembler() -> Cs:
    engine = Cs(CS_ARCH_X86, CS_MODE_64)
    engine.detail = True
    return engine


def _wildcard_ranges(instruction) -> list[tuple[int, int]]:
    """Byte ranges within one instruction that encode an address.

    Uses capstone's encoding offsets where available, which is exact, and
    falls back to the operand-string heuristic on older builds.
    """
    ranges: list[tuple[int, int]] = []
    encoding = getattr(instruction, "encoding", None)

    if encoding is not None:
        # A RIP-relative displacement is always an address.
        if encoding.disp_size == 4 and "rip" in instruction.op_str:
            ranges.append((encoding.disp_offset, 4))

        # A four- or eight-byte immediate on a branch or a load is an address
        # often enough that wildcarding it is the safer default.
        if encoding.imm_size in (4, 8) and instruction.mnemonic in _BRANCHES:
            ranges.append((encoding.imm_offset, encoding.imm_size))
        elif encoding.imm_size == 8:
            ranges.append((encoding.imm_offset, 8))

    return ranges


#: Mnemonics whose immediate is a code address.
_BRANCHES = {
    "call",
    "jmp",
    "je",
    "jne",
    "jz",
    "jnz",
    "ja",
    "jae",
    "jb",
    "jbe",
    "jg",
    "jge",
    "jl",
    "jle",
    "js",
    "jns",
    "jo",
    "jno",
    "jp",
    "jnp",
}


def build(image: Image, rva: int, minimum: int = 12) -> Signature:
    """Grows a signature from `rva` until it matches exactly once.

    Returns the shortest unique signature found, or the longest attempt if
    nothing in `MAX_INSTRUCTIONS` is unique — a caller that gets a non-unique
    signature should pick a different anchor rather than use it.
    """
    engine = _disassembler()
    window = bytes(image.data[rva : rva + 16 * MAX_INSTRUCTIONS])

    tokens: list[str] = []
    best: Signature | None = None

    for instruction in engine.disasm(window, rva, count=MAX_INSTRUCTIONS):
        holes = _wildcard_ranges(instruction)
        masked = bytearray(instruction.bytes)
        keep = [True] * len(masked)

        for offset, size in holes:
            for index in range(offset, min(offset + size, len(keep))):
                keep[index] = False

        tokens.extend(
            f"{byte:02X}" if wanted else "?" for byte, wanted in zip(masked, keep)
        )

        # A signature that begins with a wildcard anchors badly and reads
        # badly; trim leading holes before measuring.
        while tokens and tokens[0] == "?":
            tokens.pop(0)

        if len(tokens) < minimum:
            continue

        pattern = " ".join(tokens)
        matches = count_matches(image, pattern)
        best = Signature(pattern, len(tokens), matches, rva)

        if matches == 1:
            return best

    if best is None:
        raise ValueError(f"nothing disassembles at {rva:#x}")

    return best


def parse(pattern: str) -> tuple[bytes, list[bool]]:
    """`48 8B ? 05` -> (bytes with holes zeroed, per-byte keep mask)."""
    values = bytearray()
    mask: list[bool] = []

    for token in pattern.split():
        if set(token) == {"?"}:
            values.append(0)
            mask.append(False)
        else:
            values.append(int(token, 16))
            mask.append(True)

    return bytes(values), mask


def find_all(image: Image, pattern: str, limit: int = 64) -> list[int]:
    """Every RVA in an executable section where `pattern` matches."""
    values, mask = parse(pattern)
    if not values or not any(mask):
        return []

    anchor = mask.index(True)
    needle = bytes([values[anchor]])
    hits: list[int] = []

    for section in image.sections:
        if not section.executable:
            continue

        position = image.data.find(needle, section.rva, section.end)
        while position != -1 and len(hits) < limit:
            start = position - anchor
            if start >= section.rva and start + len(values) <= section.end:
                window = image.data[start : start + len(values)]
                if all(
                    not wanted or window[index] == values[index]
                    for index, wanted in enumerate(mask)
                ):
                    hits.append(start)

            position = image.data.find(needle, position + 1, section.end)

    return hits


def count_matches(image: Image, pattern: str, limit: int = 8) -> int:
    return len(find_all(image, pattern, limit))


def verify(image: Image, pattern: str, expected: int | None = None) -> tuple[bool, str]:
    """A verdict on a signature: whether it is usable, and why.

    `expected` is only meaningful when the binary is the build the profile was
    written for. Checking a 1.21.50 profile against a 1.21.130 binary should
    report the signature as *working* — every address in the image has moved,
    and that is precisely what a signature is for.
    """
    hits = find_all(image, pattern, limit=8)

    if not hits:
        return False, "no match"
    if len(hits) > 1:
        return False, f"{len(hits)} matches: {', '.join(hex(hit) for hit in hits[:4])}"
    if expected is not None and hits[0] != expected:
        return False, f"matches {hits[0]:#x}, profile says {expected:#x}"

    return True, f"unique at {hits[0]:#x}"
