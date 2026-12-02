"""Finding virtual tables, and the families of classes that share them.

A class's virtual table is a run of pointers into `.text` whose first slot is
the address code takes when it installs the table. That gives a reliable way
to enumerate tables: every start is named by some constructor, and nothing
names the middle of one.

The useful part is what falls out afterwards. Two classes in the same hierarchy
share every method neither of them overrode, at the same index — so a table can
be recognised as a relative of another by how many entries they hold in common
at matching positions. That turns "which slot is `baseTick`?" from a guess into
a question with evidence: an inherited method appears at one index across the
whole family, and an override appears in exactly one table.
"""

from __future__ import annotations

from collections import Counter
from dataclasses import dataclass

from .image import Image
from .xref import ReferenceIndex


@dataclass
class VTable:
    """A run of code pointers whose start something takes the address of."""

    rva: int
    entries: list[int]

    def __len__(self) -> int:
        return len(self.entries)

    def at(self, index: int) -> int | None:
        return self.entries[index] if index < len(self.entries) else None

    def shares_with(self, other: VTable) -> int:
        """How many slots hold the same function in both, at the same index."""
        return sum(
            1
            for index in range(min(len(self), len(other)))
            if self.entries[index] == other.entries[index]
        )


def read_table(image: Image, rva: int, stop: int | None = None, limit: int = 4096) -> list[int]:
    """The code pointers at `rva`, up to where the table ends.

    A table ends either where the pointers stop looking like code or where the
    next table begins — and `stop` is what supplies the second. Without it a
    read runs straight through the end of one table into the next, because
    they sit flush against each other and nothing in the bytes marks the seam.
    """
    entries = []
    text = image.text

    for index in range(limit):
        slot = rva + index * 8
        if stop is not None and slot >= stop:
            break
        if not image.is_valid(slot):
            break

        target = image.va_to_rva(image.u64(slot))
        if not text.contains(target):
            break

        entries.append(target)

    return entries


def find_tables(image: Image, index: ReferenceIndex, minimum: int = 8) -> list[VTable]:
    """Every plausible virtual table in the image.

    Candidates are the addresses code names that happen to be followed by a run
    of code pointers. `minimum` filters out the many one- and two-pointer runs
    that are jump tables and stray data rather than class tables.
    """
    tables = []
    targets = index.targets

    for position, rva in enumerate(targets):
        section = image.section_of(rva)
        if section is None or section.executable or section.name not in (".rdata", ".data"):
            continue

        # The next address code names is where this table has to stop.
        stop = targets[position + 1] if position + 1 < len(targets) else section.end
        entries = read_table(image, rva, stop=min(stop, section.end))

        if len(entries) >= minimum:
            tables.append(VTable(rva, entries))

    return tables


def family_of(anchor: VTable, tables: list[VTable], fraction: float = 0.5) -> list[VTable]:
    """Tables that look like relatives of `anchor`.

    Relatedness is measured as the proportion of the shorter table's slots that
    hold the same function at the same index. A raw count would let a very long
    table qualify on coincidence alone, and would exclude a small sibling that
    happens to match on everything it has.
    """
    family = []

    for table in tables:
        if table.rva == anchor.rva or not table.entries:
            continue

        overlap = min(len(anchor), len(table))
        if overlap and anchor.shares_with(table) / overlap >= fraction:
            family.append(table)

    return family


def consensus_at(family: list[VTable], slot: int) -> Counter:
    """What the family holds at one slot, most common first.

    A slot whose entry is inherited shows one function across nearly the whole
    family. A slot everybody overrides shows a different function per table,
    which is itself worth knowing: it means the index is real but the address
    is not shared, so it has to be hooked per class.
    """
    return Counter(
        table.at(slot) for table in family if table.at(slot) is not None
    )
