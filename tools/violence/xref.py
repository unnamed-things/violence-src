"""Finding the code that refers to an address.

Two forms cover nearly everything worth chasing in a 64-bit binary:

  * RIP-relative operands — `lea rcx, [rip+disp]` to take the address of a
    string, a vtable or a type descriptor, and `mov` to load a global.
  * `call rel32` — a direct call to a known function.

Both are matched by scanning for the opcode bytes and checking the
displacement, which keeps the search at `bytes.find` speed rather than
disassembling a hundred megabytes.
"""

from __future__ import annotations

import bisect
from array import array
from dataclasses import dataclass

from .image import Image

#: `lea` and `mov` with a REX.W or REX.WR prefix, which is how a 64-bit
#: address operand is encoded. The value is the ModR/M-bearing opcode.
_RIP_FORMS: tuple[tuple[bytes, int], ...] = (
    (b"\x48\x8d", 7),  # lea  r64, [rip+disp32]
    (b"\x4c\x8d", 7),  # lea  r64(ext), [rip+disp32]
    (b"\x48\x8b", 7),  # mov  r64, [rip+disp32]
    (b"\x4c\x8b", 7),  # mov  r64(ext), [rip+disp32]
    (b"\x48\x89", 7),  # mov  [rip+disp32], r64
    (b"\x4c\x89", 7),  # mov  [rip+disp32], r64(ext)
)


@dataclass(frozen=True)
class Reference:
    """One instruction that mentions an address."""

    site: int
    target: int
    kind: str

    def __str__(self) -> str:
        return f"{self.kind} at {self.site:#x} -> {self.target:#x}"


@dataclass(frozen=True)
class Slot:
    """A function's place in a virtual table."""

    table: int
    index: int
    function: int

    def __str__(self) -> str:
        return f"vtable {self.table:#010x} slot {self.index}"


class ReferenceIndex:
    """Every address `.text` takes the address of, sorted for reverse lookup.

    Built in one pass so that "which of these thousands of addresses does code
    actually name?" becomes a binary search rather than a scan per question.
    That is what makes finding the start of a virtual table tractable: a table
    is loaded by its first slot and nothing ever points into its middle, so the
    nearest referenced address at or below a slot *is* the table.
    """

    def __init__(self, image: Image, sections: tuple[str, ...] = (".rdata", ".data")) -> None:
        self.image = image
        ranges = [
            (section.rva, section.end)
            for section in image.sections
            if section.name in sections
        ]

        targets = array("L")
        text = image.text

        for prefix, length in _RIP_FORMS:
            position = image.data.find(prefix, text.rva, text.end)
            while position != -1:
                modrm = image.data[position + 2]
                if modrm & 0xC7 == 0x05 and position + length <= text.end:
                    target = position + length + image.i32(position + 3)
                    if any(start <= target < end for start, end in ranges):
                        targets.append(target)

                position = image.data.find(prefix, position + 1, text.end)

        self.targets = array("L", sorted(set(targets)))

    def __len__(self) -> int:
        return len(self.targets)

    def is_referenced(self, rva: int) -> bool:
        index = bisect.bisect_left(self.targets, rva)
        return index < len(self.targets) and self.targets[index] == rva

    def nearest_at_or_below(self, rva: int) -> int | None:
        index = bisect.bisect_right(self.targets, rva) - 1
        return self.targets[index] if index >= 0 else None

    def table_of(self, slot: int, limit: int = 4096) -> Slot | None:
        """The virtual table a pointer slot belongs to, and its index.

        `limit` guards against latching onto an unrelated reference far above:
        a table with more than that many entries does not exist in practice.
        """
        start = self.nearest_at_or_below(slot)
        if start is None or slot - start > limit * 8 or (slot - start) % 8 != 0:
            return None

        return Slot(table=start, index=(slot - start) // 8, function=0)


def rip_references(image: Image, target: int, limit: int = 64) -> list[Reference]:
    """Every RIP-relative instruction in `.text` whose operand is `target`."""
    text = image.text
    found: list[Reference] = []

    for prefix, length in _RIP_FORMS:
        position = image.data.find(prefix, text.rva, text.end)
        while position != -1 and len(found) < limit:
            # ModR/M with mod=00 and r/m=101 is the RIP-relative form.
            modrm = image.data[position + 2]
            if modrm & 0xC7 == 0x05 and position + length <= text.end:
                if position + length + image.i32(position + 3) == target:
                    found.append(Reference(position, target, prefix.hex(" ")))

            position = image.data.find(prefix, position + 1, text.end)

    found.sort(key=lambda reference: reference.site)
    return found


def call_sites(image: Image, target: int, limit: int = 256) -> list[Reference]:
    """Every `call rel32` in `.text` that lands on `target`."""
    text = image.text
    found: list[Reference] = []

    position = image.data.find(b"\xe8", text.rva, text.end)
    while position != -1 and len(found) < limit:
        if position + 5 <= text.end and position + 5 + image.i32(position + 1) == target:
            found.append(Reference(position, target, "call"))
        position = image.data.find(b"\xe8", position + 1, text.end)

    return found


def callees(image: Image, start: int, end: int) -> list[int]:
    """Direct call targets inside one function, in the order they appear.

    Approximate by construction — the scan does not know instruction
    boundaries, so a `0xE8` byte inside an operand can produce a spurious
    entry. Targets are filtered to `.text`, which removes most of them.
    """
    text = image.text
    targets: list[int] = []

    position = image.data.find(b"\xe8", start, end)
    while position != -1:
        if position + 5 <= end:
            target = position + 5 + image.i32(position + 1)
            if text.contains(target):
                targets.append(target)
        position = image.data.find(b"\xe8", position + 1, end)

    return targets


def vtable_containing(image: Image, function: int, search_back: int = 0x4000) -> list[Slot]:
    """Virtual tables holding `function`, with the slot it occupies.

    A vtable is a run of pointers into `.text`; this walks backwards from each
    slot holding `function` for as long as the preceding slots also look like
    code, and reports where the run begins. The index comes out of the same
    walk, so it cannot disagree with the table it was measured against.
    """
    import struct as _struct

    slots: list[Slot] = []
    text = image.text
    pointer = _struct.pack("<Q", image.rva_to_va(function))

    for section in image.sections:
        if section.executable or section.name not in (".rdata", ".data"):
            continue

        for slot in image.find_all(pointer, section):
            if slot % 8 != 0:
                continue

            start = slot
            while start - 8 >= section.rva and slot - start < search_back:
                candidate = image.va_to_rva(image.u64(start - 8))
                if not text.contains(candidate):
                    break
                start -= 8

            slots.append(Slot(table=start, index=(slot - start) // 8, function=function))

    return sorted(set(slots), key=lambda entry: entry.table)


def vtable_slots(
    image: Image, index: ReferenceIndex, function: int, limit: int = 32
) -> list[Slot]:
    """Every virtual table holding `function`, with its start verified.

    Unlike [`vtable_containing`], the start is not guessed from what the
    surrounding bytes look like — it is the nearest address code actually takes
    the address of, which is where the table must begin.
    """
    import struct as _struct

    pointer = _struct.pack("<Q", image.rva_to_va(function))
    found: list[Slot] = []

    for section in image.sections:
        if section.executable or section.name not in (".rdata", ".data"):
            continue

        for slot in image.find_all(pointer, section):
            if slot % 8 != 0 or len(found) >= limit:
                continue

            located = index.table_of(slot)
            if located is not None:
                found.append(Slot(located.table, located.index, function))

    return sorted(found, key=lambda entry: (entry.table, entry.index))


def index_in_vtable(image: Image, vtable: int, function: int, limit: int = 1024) -> int | None:
    """The slot `function` occupies in `vtable`, if it is there."""
    for index in range(limit):
        slot = vtable + index * 8
        if not image.is_valid(slot):
            return None

        target = image.va_to_rva(image.u64(slot))
        if target == function:
            return index
        if not image.text.contains(target):
            return None

    return None
