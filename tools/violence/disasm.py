"""Reading a stretch of code as text.

Most questions about a function are answered by reading its instructions: how
many arguments it takes, which of them it keeps, what it calls. The listing
here annotates the two things a reader would otherwise have to work out by
hand — where a RIP-relative operand points, and what is sitting there when it
points at a string — because those are what identify a function.

Addresses are printed as RVAs throughout, matching the rest of the tooling and
the profiles, so a line can be pasted straight into a lookup.
"""

from __future__ import annotations

from collections.abc import Iterator
from dataclasses import dataclass

from capstone import CS_ARCH_X86, CS_MODE_64, CS_OP_IMM, Cs

from .image import Image

#: The longest an x86-64 instruction can be. A listing that stops mid
#: instruction is worse than one that reads a few bytes too far, so a bounded
#: request reads this much per instruction asked for.
_MAX_INSTRUCTION = 15

#: A string has to be at least this long, and wholly printable, before it is
#: worth showing next to the instruction that loaded it.
_MIN_STRING = 4


@dataclass(frozen=True)
class Line:
    """One disassembled instruction, ready to print."""

    rva: int
    raw: bytes
    mnemonic: str
    operands: str
    #: What the operands point at, where that could be worked out.
    note: str | None = None

    def __str__(self) -> str:
        encoded = " ".join(f"{byte:02x}" for byte in self.raw)
        text = f"{self.rva:#010x}  {encoded:<26}  {self.mnemonic:<7} {self.operands}"
        return f"{text}  ; {self.note}" if self.note else text


def _engine() -> Cs:
    engine = Cs(CS_ARCH_X86, CS_MODE_64)
    engine.detail = True
    return engine


def _string_at(image: Image, rva: int) -> str | None:
    """A readable C string at `rva`, or None if there is not one there."""
    if not image.is_valid(rva):
        return None

    text = image.cstring(rva, limit=96)
    if len(text) < _MIN_STRING or not text.isprintable():
        return None
    return text


def _rip_target(image: Image, instruction) -> int | None:
    """The RVA a RIP-relative operand resolves to."""
    if "rip" not in instruction.op_str:
        return None

    encoding = getattr(instruction, "encoding", None)
    if encoding is None or encoding.disp_size != 4:
        return None

    target = instruction.address + instruction.size + instruction.disp
    return target if image.is_valid(target) else None


def annotate(image: Image, instruction) -> str | None:
    """What an instruction's operands refer to, in a few words.

    Returns None when there is nothing worth saying, which is most of the time
    — a note on every line is noise rather than annotation.
    """
    target = _rip_target(image, instruction)
    if target is not None:
        text = _string_at(image, target)
        return f'{target:#x} "{text}"' if text else f"{target:#x}"

    # A direct call or jump. Capstone reports the absolute target, which is an
    # RVA here because that is the address the code was disassembled at.
    if instruction.mnemonic in ("call", "jmp") and instruction.operands:
        operand = instruction.operands[0]
        if operand.type == CS_OP_IMM:
            return f"-> {operand.imm:#x}"

    return None


def disassemble(
    image: Image,
    start: int,
    *,
    end: int | None = None,
    count: int | None = None,
) -> Iterator[Line]:
    """Instructions from `start`, stopping at `end` or after `count` of them.

    With neither bound this runs to the end of the image, which is rarely what
    a caller wants; pass one of them.
    """
    stop = end if end is not None else image.size
    length = stop - start
    if count is not None:
        length = min(length, count * _MAX_INSTRUCTION)

    produced = 0
    for instruction in _engine().disasm(image.read(start, length), start):
        if end is not None and instruction.address >= end:
            return

        yield Line(
            rva=instruction.address,
            raw=instruction.bytes,
            mnemonic=instruction.mnemonic,
            operands=instruction.op_str,
            note=annotate(image, instruction),
        )

        produced += 1
        if count is not None and produced >= count:
            return
