"""Exact function boundaries, from the exception directory.

Every function in an x64 PE has a `RUNTIME_FUNCTION` entry in `.pdata` giving
its first and last byte, because the unwinder needs it. That makes function
boundaries a lookup rather than the usual guess-from-`int3`-padding heuristic,
and it is exact even for functions with no recognisable prologue.

    typedef struct {
        DWORD BeginAddress;
        DWORD EndAddress;
        DWORD UnwindInfoAddress;
    } RUNTIME_FUNCTION;   // 12 bytes, sorted by BeginAddress
"""

from __future__ import annotations

import bisect
import struct
from array import array
from dataclasses import dataclass

from .image import Image


@dataclass(frozen=True)
class Function:
    """One entry from the exception directory."""

    start: int
    end: int

    @property
    def size(self) -> int:
        return self.end - self.start

    def contains(self, rva: int) -> bool:
        return self.start <= rva < self.end


class FunctionTable:
    """Every function in the image, indexed for containment queries."""

    def __init__(self, image: Image) -> None:
        self.image = image
        self._starts = array("L")
        self._ends = array("L")

        section = image.section(".pdata")
        if section is None:
            raise ValueError("image has no .pdata; function bounds are unavailable")

        block = bytes(image.data[section.rva : section.rva + section.size])
        text = image.text

        for start, end, _unwind in struct.iter_unpack("<III", block[: len(block) // 12 * 12]):
            # The table is zero-padded to the section size, and chained
            # entries for the same function appear out of range.
            if start == 0 or not text.contains(start) or end <= start:
                continue
            self._starts.append(start)
            self._ends.append(end)

    def __len__(self) -> int:
        return len(self._starts)

    def containing(self, rva: int) -> Function | None:
        """The function `rva` falls inside, if any."""
        index = bisect.bisect_right(self._starts, rva) - 1
        if index < 0:
            return None

        start, end = self._starts[index], self._ends[index]
        return Function(start, end) if start <= rva < end else None

    def start_of(self, rva: int) -> int | None:
        """The first byte of the function containing `rva`."""
        function = self.containing(rva)
        return None if function is None else function.start

    def at(self, rva: int) -> Function | None:
        """The function beginning exactly at `rva`."""
        index = bisect.bisect_left(self._starts, rva)
        if index < len(self._starts) and self._starts[index] == rva:
            return Function(self._starts[index], self._ends[index])
        return None

    def all(self):
        for start, end in zip(self._starts, self._ends):
            yield Function(start, end)

    def __repr__(self) -> str:
        return f"<FunctionTable {len(self)} functions>"
