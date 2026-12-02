"""Reading `symbols/catalogue.toml`, the list of things the client may name.

Shared with the Rust side, which generates typed constants from the same file.
Keeping one source of truth is the whole point: a symbol the tools can find
but the client cannot name is useless, and vice versa.
"""

from __future__ import annotations

import tomllib
from dataclasses import dataclass
from pathlib import Path

#: Section names, in the order the profile writer emits them.
KINDS = ("function", "global", "vidx", "field", "constant")


def repository_root() -> Path:
    """The checkout root, found from this file's location."""
    return Path(__file__).resolve().parents[2]


def symbols_directory() -> Path:
    return repository_root() / "symbols"


@dataclass(frozen=True)
class CatalogueEntry:
    name: str
    kind: str
    description: str

    @property
    def is_address(self) -> bool:
        return self.kind in ("function", "global")


class Catalogue:
    """Every symbol the client is allowed to name."""

    def __init__(self, path: Path | None = None) -> None:
        self.path = path or (symbols_directory() / "catalogue.toml")
        document = tomllib.loads(self.path.read_text(encoding="utf-8"))

        self.entries: list[CatalogueEntry] = [
            CatalogueEntry(name, kind, description)
            for kind in KINDS
            for name, description in sorted(document.get(kind, {}).items())
        ]

    def of_kind(self, kind: str) -> list[CatalogueEntry]:
        return [entry for entry in self.entries if entry.kind == kind]

    def get(self, kind: str, name: str) -> CatalogueEntry | None:
        for entry in self.entries:
            if entry.kind == kind and entry.name == name:
                return entry
        return None

    def __len__(self) -> int:
        return len(self.entries)

    def __iter__(self):
        return iter(self.entries)

    def __repr__(self) -> str:
        return f"<Catalogue {len(self.entries)} symbols from {self.path.name}>"
