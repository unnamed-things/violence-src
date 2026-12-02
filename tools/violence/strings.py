"""Finding strings and the code that uses them.

With RTTI stripped from the game's own classes, a distinctive string is the
most reliable way into an unknown function: find the message, find the `lea`
that loads it, and the function containing that `lea` is the one that emits it.
"""

from __future__ import annotations

from dataclasses import dataclass

from .functions import FunctionTable
from .image import Image
from .xref import Reference, rip_references


@dataclass(frozen=True)
class FoundString:
    """A string literal in the image."""

    rva: int
    text: str
    section: str

    def __str__(self) -> str:
        return f"{self.rva:#010x} [{self.section}] {self.text!r}"


def search(image: Image, needle: str, limit: int = 64, exact: bool = False) -> list[FoundString]:
    """Null-terminated ASCII strings containing (or equal to) `needle`."""
    encoded = needle.encode("utf-8")
    found: list[FoundString] = []

    for section in image.sections:
        if section.executable or section.name not in (".rdata", ".data"):
            continue

        position = image.data.find(encoded, section.rva, section.end)
        while position != -1 and len(found) < limit:
            start = _start_of_string(image, position, section.rva)
            text = image.cstring(start)

            if not exact or text == needle:
                found.append(FoundString(start, text, section.name))

            position = image.data.find(encoded, position + 1, section.end)

    # The same literal is often reached from several offsets into itself.
    unique = {entry.rva: entry for entry in found}
    return sorted(unique.values(), key=lambda entry: entry.rva)


def _start_of_string(image: Image, position: int, floor: int, back: int = 256) -> int:
    """Walks back to the null terminator that precedes a literal."""
    start = position
    while start > floor and start > position - back and image.data[start - 1] != 0:
        start -= 1
    return start


@dataclass
class Usage:
    """A function that references a string."""

    string: FoundString
    reference: Reference
    function: int | None

    def __str__(self) -> str:
        where = f"{self.function:#010x}" if self.function is not None else "?"
        return f"{where}  (ref at {self.reference.site:#x})  {self.string.text!r}"


def users(
    image: Image, table: FunctionTable, string: FoundString, limit: int = 32
) -> list[Usage]:
    """The functions that load `string`'s address."""
    return [
        Usage(string, reference, table.start_of(reference.site))
        for reference in rip_references(image, string.rva, limit)
    ]
