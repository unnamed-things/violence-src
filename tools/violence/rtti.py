"""MSVC RTTI: recovering class names and virtual tables from the binary.

Bedrock ships with RTTI enabled, which is the single most useful fact about
it. Every polymorphic class leaves a type descriptor holding its decorated
name, and every vtable is preceded by a pointer to a locator that points back
at that descriptor. Walking that chain turns an anonymous 125 MB blob into a
list of named classes with their virtual tables — which is where virtual
indices and most hookable functions come from.

Layout, for x64:

    TypeDescriptor      +0x00  void* vftable
                        +0x08  void* spare
                        +0x10  char  name[]        ".?AVGameMode@@"

    CompleteObjectLocator
                        +0x00  u32 signature       (1 on x64)
                        +0x04  u32 offset
                        +0x08  u32 cdOffset
                        +0x0C u32 typeDescriptor   (RVA)
                        +0x10 u32 classHierarchy   (RVA)
                        +0x14 u32 self             (RVA)

    vtable              -0x08  CompleteObjectLocator*   (absolute address)
                        +0x00  first virtual function
"""

from __future__ import annotations

import struct
from dataclasses import dataclass, field

from .image import Image

#: Decorated-name prefixes: `V` for classes, `U` for structs.
_TYPE_PREFIXES = (b".?AV", b".?AU")


def undecorate(decorated: str) -> str:
    """`.?AVValue@Json@@` becomes `Json::Value`.

    Deliberately simple: enough for the plain and namespaced classes a client
    cares about. Templates keep their decorated argument list, which is ugly
    but unambiguous, and is still perfectly usable as a lookup key.
    """
    name = decorated
    for prefix in (".?AV", ".?AU"):
        if name.startswith(prefix):
            name = name[len(prefix) :]
            break

    if name.endswith("@@"):
        name = name[:-2]

    parts = [part for part in name.split("@") if part]
    return "::".join(reversed(parts)) if parts else decorated


@dataclass
class ClassInfo:
    """One RTTI-described class and the vtables found for it."""

    name: str
    decorated: str
    type_descriptor: int
    #: RVAs of vtables whose locator points at this class, in address order.
    vtables: list[int] = field(default_factory=list)

    @property
    def vtable(self) -> int | None:
        """The primary vtable, which is the first one emitted."""
        return self.vtables[0] if self.vtables else None


class RttiIndex:
    """Every RTTI-described class in an image, built in one pass."""

    def __init__(self, image: Image) -> None:
        self.image = image
        self.classes: dict[str, ClassInfo] = {}
        self._by_descriptor: dict[int, ClassInfo] = {}

        self._find_type_descriptors()
        self._find_vtables()

    # -- construction ------------------------------------------------------

    def _find_type_descriptors(self) -> None:
        for prefix in _TYPE_PREFIXES:
            for position in self.image.find_all(prefix):
                descriptor = position - 0x10
                if descriptor < 0:
                    continue

                decorated = self.image.cstring(position)
                if not decorated.endswith("@@") and "@" not in decorated:
                    continue

                name = undecorate(decorated)
                info = ClassInfo(name=name, decorated=decorated, type_descriptor=descriptor)

                # Duplicate names happen with templates instantiated in
                # several translation units; the first descriptor wins and the
                # rest still map to the same entry.
                self.classes.setdefault(name, info)
                self._by_descriptor[descriptor] = self.classes[name]

    def _find_vtables(self) -> None:
        """Locates every complete-object locator, then the vtable after it.

        Both halves are single passes. Searching the image once per locator
        would be the obvious implementation and would take hours: there are
        tens of thousands of locators and tens of megabytes of `.rdata`.
        """
        image = self.image
        candidates = [
            section
            for section in image.sections
            if not section.executable and section.name in (".rdata", ".data")
        ]

        locators: dict[int, ClassInfo] = {}
        for section in candidates:
            for locator in self._locators_in(section):
                info = self._by_descriptor.get(image.u32(locator + 0x0C))
                if info is not None:
                    locators[locator] = info

        base = image.image_base
        for section in candidates:
            start = section.rva - (section.rva % 8)
            block = bytes(image.data[start : section.end - (section.end % 8)])

            for index, (value,) in enumerate(struct.iter_unpack("<Q", block)):
                info = locators.get(value - base)
                if info is not None:
                    info.vtables.append(start + index * 8 + 8)

        for info in self.classes.values():
            info.vtables.sort()

    def _locators_in(self, section) -> list[int]:
        """Candidate locators: signature 1, self-referential, known descriptor.

        The self-reference is what makes this reliable — a run of bytes that
        happens to start with `1` is common, one that also contains its own
        RVA at +0x14 is not.
        """
        image = self.image
        found = []

        marker = struct.pack("<I", 1)
        position = image.data.find(marker, section.rva, section.end)
        while position != -1:
            if position % 4 == 0 and position + 0x18 <= section.end:
                if image.u32(position + 0x14) == position:
                    descriptor = image.u32(position + 0x0C)
                    if descriptor in self._by_descriptor:
                        found.append(position)

            position = image.data.find(marker, position + 1, section.end)

        return found

    # -- queries -----------------------------------------------------------

    def get(self, name: str) -> ClassInfo | None:
        return self.classes.get(name)

    def search(self, needle: str) -> list[ClassInfo]:
        """Classes whose name contains `needle`, case-insensitively."""
        lowered = needle.lower()
        matches = [info for info in self.classes.values() if lowered in info.name.lower()]
        return sorted(matches, key=lambda info: info.name)

    def vtable_entries(self, name: str, limit: int = 512) -> list[int]:
        """The virtual function RVAs of a class's primary vtable.

        The table ends where the pointers stop looking like code: the next
        locator, a null, or anything outside `.text`.
        """
        info = self.get(name)
        if info is None or info.vtable is None:
            return []

        return self.entries_at(info.vtable, limit)

    def entries_at(self, vtable: int, limit: int = 512) -> list[int]:
        image = self.image
        text = image.text
        entries: list[int] = []

        for index in range(limit):
            slot = vtable + index * 8
            if not image.is_valid(slot):
                break

            target = image.va_to_rva(image.u64(slot))
            if not text.contains(target):
                break

            entries.append(target)

        return entries

    def __len__(self) -> int:
        return len(self.classes)

    def __repr__(self) -> str:
        with_vtable = sum(1 for info in self.classes.values() if info.vtables)
        return f"<RttiIndex {len(self.classes)} classes, {with_vtable} with vtables>"
