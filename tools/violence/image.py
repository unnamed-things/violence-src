"""The game binary, mapped the way the loader would lay it out.

Every address in this package is an RVA — an offset from the image base — for
the same reason the Rust side works in RVAs: it is the only form that means
the same thing across runs, machines and copies of the file.

IDA is not required. IDA Free disables batch scripting anyway, so the tools
read the PE directly; when they *are* run inside IDA, `violence.ida` layers the
extra information IDA has on top of what is derived here.
"""

from __future__ import annotations

import os
import struct
import sys
from dataclasses import dataclass
from pathlib import Path

#: Where a sideloaded Bedrock install usually lands. Override with VIOLENCE_EXE.
DEFAULT_EXE_GLOB = "C:/Windows/System32/Minecraft-*/Minecraft.Windows.exe"


@dataclass(frozen=True)
class Section:
    """One section of the image, as the loader maps it."""

    name: str
    rva: int
    size: int
    file_offset: int
    file_size: int
    characteristics: int

    @property
    def executable(self) -> bool:
        return bool(self.characteristics & 0x20000000)

    @property
    def writable(self) -> bool:
        return bool(self.characteristics & 0x80000000)

    @property
    def end(self) -> int:
        return self.rva + self.size

    def contains(self, rva: int) -> bool:
        return self.rva <= rva < self.end


class Image:
    """A PE file laid out by RVA, indexable as one flat byte buffer.

    Laying the sections out the way the loader does — rather than working in
    file offsets — means an RVA read here is the same RVA the client will use
    at runtime, with no conversion step to get wrong.
    """

    def __init__(self, path: str | os.PathLike[str]) -> None:
        self.path = Path(path)
        raw = self.path.read_bytes()

        lfanew = struct.unpack_from("<I", raw, 0x3C)[0]
        if raw[lfanew : lfanew + 4] != b"PE\0\0":
            raise ValueError(f"{self.path} is not a PE file")

        section_count = struct.unpack_from("<H", raw, lfanew + 6)[0]
        optional_size = struct.unpack_from("<H", raw, lfanew + 20)[0]
        optional = lfanew + 24

        magic = struct.unpack_from("<H", raw, optional)[0]
        if magic != 0x20B:
            raise ValueError(f"{self.path} is not a 64-bit PE")

        self.image_base: int = struct.unpack_from("<Q", raw, optional + 0x18)[0]
        self.size: int = struct.unpack_from("<I", raw, optional + 0x38)[0]
        self.timestamp: int = struct.unpack_from("<I", raw, lfanew + 8)[0]

        self.data = bytearray(self.size)
        self.sections: list[Section] = []

        table = optional + optional_size
        for index in range(section_count):
            entry = table + index * 40
            name = raw[entry : entry + 8].rstrip(b"\0").decode("ascii", "replace")
            virtual_size, rva, file_size, file_offset = struct.unpack_from("<IIII", raw, entry + 8)
            characteristics = struct.unpack_from("<I", raw, entry + 36)[0]

            self.sections.append(
                Section(name, rva, virtual_size, file_offset, file_size, characteristics)
            )

            copied = min(file_size, virtual_size)
            if copied and file_offset + copied <= len(raw):
                self.data[rva : rva + copied] = raw[file_offset : file_offset + copied]

    # -- lookup ------------------------------------------------------------

    def section_of(self, rva: int) -> Section | None:
        for section in self.sections:
            if section.contains(rva):
                return section
        return None

    def section(self, name: str) -> Section | None:
        for section in self.sections:
            if section.name == name:
                return section
        return None

    @property
    def text(self) -> Section:
        section = self.section(".text")
        if section is None:
            raise ValueError("image has no .text section")
        return section

    def is_valid(self, rva: int) -> bool:
        return 0 < rva < self.size and self.section_of(rva) is not None

    # -- reading -----------------------------------------------------------

    def read(self, rva: int, length: int) -> bytes:
        return bytes(self.data[rva : rva + length])

    def u8(self, rva: int) -> int:
        return self.data[rva]

    def u32(self, rva: int) -> int:
        return struct.unpack_from("<I", self.data, rva)[0]

    def i32(self, rva: int) -> int:
        return struct.unpack_from("<i", self.data, rva)[0]

    def u64(self, rva: int) -> int:
        return struct.unpack_from("<Q", self.data, rva)[0]

    def va_to_rva(self, va: int) -> int:
        """A runtime address as recorded in the file, back to an RVA."""
        return va - self.image_base

    def rva_to_va(self, rva: int) -> int:
        return rva + self.image_base

    def cstring(self, rva: int, limit: int = 512) -> str:
        end = self.data.find(b"\0", rva, rva + limit)
        if end == -1:
            end = rva + limit
        return self.data[rva:end].decode("utf-8", "replace")

    # -- searching ---------------------------------------------------------

    def find_all(self, needle: bytes, section: Section | None = None) -> list[int]:
        """Every RVA at which `needle` appears, optionally within one section."""
        start = section.rva if section else 0
        end = section.end if section else self.size

        hits = []
        position = self.data.find(needle, start, end)
        while position != -1:
            hits.append(position)
            position = self.data.find(needle, position + 1, end)
        return hits

    def file_version(self) -> tuple[int, int, int, int] | None:
        """The build number from the VS_FIXEDFILEINFO resource.

        Read by locating the fixed-info signature rather than walking the
        resource directory: there is exactly one in a game binary, and the
        four numbers are all these tools need.
        """
        signature = b"\xbd\x04\xef\xfe"
        for position in self.find_all(signature):
            # dwFileVersionMS and LS follow the signature, struct version and
            # a repeat of the same numbers in the product fields.
            most, least = struct.unpack_from("<II", self.data, position + 8)
            if most >> 16 in (1, 2):
                return (most >> 16, most & 0xFFFF, least >> 16, least & 0xFFFF)
        return None

    def release(self) -> str | None:
        """The version as a profile name, e.g. `1.21.50`."""
        version = self.file_version()
        return None if version is None else "%d.%d.%d" % version[:3]

    def __repr__(self) -> str:
        return f"<Image {self.path.name} base={self.image_base:#x} size={self.size:#x}>"


@dataclass(frozen=True)
class Installation:
    """A sideloaded game folder, and the version its name claims."""

    path: Path
    version: tuple[int, ...]

    @property
    def release(self) -> str:
        return ".".join(str(part) for part in self.version[:3])

    def __str__(self) -> str:
        return f"{self.release} ({self.path.parent.name})"


def installations(root: str = "C:/Windows/System32") -> list[Installation]:
    """Every sideloaded game found, oldest version first.

    Sorted numerically. Sorting these by name puts `1.21.101` after `1.21.50`,
    which is how a tool ends up silently reading the wrong binary.
    """
    found = []

    for folder in Path(root).glob("Minecraft-*"):
        executable = folder / "Minecraft.Windows.exe"
        if not executable.is_file():
            continue

        digits = folder.name.removeprefix("Minecraft-").split(".")
        try:
            version = tuple(int(part) for part in digits)
        except ValueError:
            continue

        found.append(Installation(executable, version))

    return sorted(found, key=lambda entry: entry.version)


def locate_executable(explicit: str | None = None, release: str | None = None) -> Path:
    """Finds the game binary: an explicit path, `$VIOLENCE_EXE`, or a search.

    When several versions are installed the newest wins, but the choice is
    always announced — a tool that quietly picks a different binary than the
    one you meant produces signatures that verify perfectly and are useless.
    """
    if explicit:
        return Path(explicit)

    if not release:
        from_environment = os.environ.get("VIOLENCE_EXE")
        if from_environment:
            return Path(from_environment)

    found = installations()
    if not found:
        raise FileNotFoundError(
            "cannot find Minecraft.Windows.exe; pass --exe or set VIOLENCE_EXE"
        )

    if release:
        for entry in found:
            if entry.release == release:
                return entry.path

        available = ", ".join(entry.release for entry in found)
        raise FileNotFoundError(f"no installed game for {release}; found {available}")

    chosen = found[-1]
    if len(found) > 1:
        print(
            f"[violence] {len(found)} versions installed; using {chosen}. "
            f"Pass --version to choose another.",
            file=sys.stderr,
        )

    return chosen.path


def open_image(explicit: str | None = None, release: str | None = None) -> Image:
    return Image(locate_executable(explicit, release))
