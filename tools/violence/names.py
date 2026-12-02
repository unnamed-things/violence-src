"""Recovering real function names from the binary.

Bedrock ships with RTTI stripped from its own classes, so there is no direct
map from `GameMode` to a vtable. What survives is subtler and almost as
useful: every lambda stored in a `std::function` leaves a type descriptor, and
MSVC decorates a lambda with the *enclosing function's* mangled name.

    .?AV<lambda_1>@?1??_LoadRenderer@MinecraftGame@@AEAAXXZ@
                        ^^^^^^^^^^^^^^^^^^^^^^^^^
                        MinecraftGame::_LoadRenderer

That yields a directory of several thousand genuinely named functions in a
binary that otherwise has none. Turning a name into an address takes one more
hop, described on [`NameIndex.locate`].
"""

from __future__ import annotations

import re
from dataclasses import dataclass, field

from .functions import FunctionTable
from .image import Image
from .xref import ReferenceIndex, index_in_vtable, rip_references, vtable_slots

#: `??Name@Class@Namespace@@` — the enclosing function of a lambda, followed by
#: the calling-convention letter that starts its signature.
_ENCLOSING = re.compile(r"\?\?(_?[A-Za-z0-9_]+)@([A-Za-z0-9_@]*?)@@[A-Z]")

#: Namespaces that come from vendored third-party code rather than the game.
_VENDOR_PREFIXES = ("rtc::", "webrtc::", "cricket::", "absl::", "std::", "sigslot::")


@dataclass
class NamedFunction:
    """A function name recovered from a lambda descriptor."""

    name: str
    #: RVAs of the lambda type descriptors that mention this function.
    descriptors: list[int] = field(default_factory=list)

    @property
    def is_vendor(self) -> bool:
        return self.name.startswith(_VENDOR_PREFIXES)

    @property
    def class_name(self) -> str | None:
        return self.name.rsplit("::", 1)[0] if "::" in self.name else None

    @property
    def method(self) -> str:
        return self.name.rsplit("::", 1)[-1]


@dataclass
class Located:
    """A guess at where a named function lives, with its reasoning."""

    name: str
    address: int | None
    #: How the address was arrived at, for a human to judge.
    route: list[str] = field(default_factory=list)
    #: Other candidates the same route produced.
    alternatives: list[int] = field(default_factory=list)

    @property
    def is_confident(self) -> bool:
        return self.address is not None and not self.alternatives


def demangle_enclosing(decorated: str) -> str | None:
    """`??_LoadRenderer@MinecraftGame@@AEAA...` -> `MinecraftGame::_LoadRenderer`."""
    match = _ENCLOSING.search(decorated)
    if match is None:
        return None

    scope = [part for part in match.group(2).split("@") if part]
    # MSVC writes the scope innermost-first; C++ reads it outermost-first.
    return "::".join([*reversed(scope), match.group(1)])


class NameIndex:
    """Every function name the binary gives away, built in one pass."""

    def __init__(self, image: Image) -> None:
        self.image = image
        self.functions: dict[str, NamedFunction] = {}

        for position in image.find_all(b".?AV<lambda"):
            name = demangle_enclosing(image.cstring(position, 512))
            if name is None:
                continue

            entry = self.functions.setdefault(name, NamedFunction(name))
            entry.descriptors.append(position - 0x10)

    # -- queries -----------------------------------------------------------

    def search(self, needle: str, include_vendor: bool = False) -> list[NamedFunction]:
        """Names containing `needle`, case-insensitively, game code first."""
        lowered = needle.lower()
        matches = [
            entry
            for entry in self.functions.values()
            if lowered in entry.name.lower() and (include_vendor or not entry.is_vendor)
        ]
        return sorted(matches, key=lambda entry: entry.name)

    def get(self, name: str) -> NamedFunction | None:
        return self.functions.get(name)

    def classes(self, include_vendor: bool = False) -> dict[str, list[str]]:
        """Method names grouped by the class they belong to."""
        grouped: dict[str, list[str]] = {}
        for entry in self.functions.values():
            if not include_vendor and entry.is_vendor:
                continue
            if entry.class_name:
                grouped.setdefault(entry.class_name, []).append(entry.method)

        for methods in grouped.values():
            methods.sort()
        return grouped

    # -- address recovery --------------------------------------------------

    def locate(self, name: str, table: FunctionTable, index: ReferenceIndex) -> Located:
        """Tries to turn a recovered name into an address.

        The route is:

        1. The lambda's type descriptor is referenced by exactly one function —
           the `_Target_type()` of the `std::function` wrapper holding it.
        2. That wrapper function sits in the wrapper's virtual table.
        3. The wrapper's virtual table is referenced where the wrapper is
           constructed, which is inside the function that created the lambda.

        Each hop can fan out, so the result carries every candidate rather
        than picking one: this is evidence for a human, not an oracle.
        """
        entry = self.functions.get(name)
        if entry is None:
            return Located(name, None, ["no descriptor for that name"])

        located = Located(name, None)
        candidates: set[int] = set()

        for descriptor in entry.descriptors:
            references = rip_references(self.image, descriptor, limit=8)
            located.route.append(f"descriptor {descriptor:#x}: {len(references)} references")

            for reference in references:
                target_type = table.start_of(reference.site)
                if target_type is None:
                    continue

                # The wrapper's table, found by asking which address code
                # actually names rather than by guessing where the run of
                # pointers begins. Guessing is what made this step fail.
                slots = vtable_slots(self.image, index, target_type)
                located.route.append(
                    f"  _Target_type at {target_type:#x} sits in {len(slots)} table(s)"
                )

                for slot in slots:
                    for use in rip_references(self.image, slot.table, limit=16):
                        owner = table.start_of(use.site)
                        if owner is not None and owner != target_type:
                            candidates.add(owner)

        ordered = sorted(candidates)
        if ordered:
            located.address = ordered[0]
            located.alternatives = ordered[1:]
            located.route.append(f"{len(ordered)} construction sites")
        else:
            located.route.append("no construction site found")

        return located

    def virtual_index(self, function: int, table_rva: int) -> int | None:
        """Convenience: which slot `function` occupies in a virtual table."""
        return index_in_vtable(self.image, table_rva, function)

    def __len__(self) -> int:
        return len(self.functions)

    def __repr__(self) -> str:
        game = sum(1 for entry in self.functions.values() if not entry.is_vendor)
        return f"<NameIndex {len(self.functions)} names, {game} from game code>"
