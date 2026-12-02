"""Command line for the symbol tooling.

    python -m violence info
    python -m violence names GameMode
    python -m violence locate MinecraftGame::_LoadRenderer
    python -m violence strings "commands.gamemode"
    python -m violence xrefs 0x1f9890
    python -m violence func 0x1f9890
    python -m violence disasm 0x1f9890 --whole
    python -m violence sig 0x1f9890
    python -m violence vtable 0x62b7428
    python -m violence coverage
    python -m violence verify
    python -m violence components
    python -m violence components AABBShapeComponent --sites

The binary is found through `--exe`, `$VIOLENCE_EXE`, or a guess at the usual
sideload location, in that order.
"""

from __future__ import annotations

import argparse
import sys

from . import signature, strings
from .catalogue import Catalogue
from .components import CANDIDATES, lookup_sites, survey
from .disasm import disassemble
from .functions import FunctionTable
from .image import Image, open_image
from .names import NameIndex
from .profile import Profile
from .xref import ReferenceIndex, call_sites, rip_references, vtable_containing, vtable_slots


def _number(text: str) -> int:
    return int(text, 0)


def command_info(image: Image, _arguments) -> int:
    table = FunctionTable(image)

    print(f"{image.path}")
    print(f"  base      {image.image_base:#x}")
    print(f"  size      {image.size:#x}")
    print(f"  release   {image.release()}  (file version {image.file_version()})")
    print(f"  functions {len(table)}")
    print("  sections:")
    for section in image.sections:
        flags = "".join(
            [
                "x" if section.executable else "-",
                "w" if section.writable else "-",
            ]
        )
        print(f"    {section.name:<10} {section.rva:#010x} {section.size:#010x} {flags}")
    return 0


def command_names(image: Image, arguments) -> int:
    index = NameIndex(image)
    print(f"{index}\n", file=sys.stderr)

    matches = index.search(arguments.needle, include_vendor=arguments.all)
    for entry in matches[: arguments.limit]:
        print(f"  {entry.name}   ({len(entry.descriptors)} descriptors)")

    print(f"\n{len(matches)} names matched", file=sys.stderr)
    return 0


def command_locate(image: Image, arguments) -> int:
    names = NameIndex(image)
    table = FunctionTable(image)
    references = ReferenceIndex(image)
    print(f"  reference index: {len(references)} addresses named by code", file=sys.stderr)

    located = names.locate(arguments.name, table, references)
    print(f"{located.name}")
    for step in located.route:
        print(f"  route: {step}")

    if located.address is None:
        print("  no address recovered")
        return 1

    print(f"  address: {located.address:#010x}" + ("" if located.is_confident else "  (ambiguous)"))
    for alternative in located.alternatives[:8]:
        print(f"  also:    {alternative:#010x}")
    return 0


def command_strings(image: Image, arguments) -> int:
    table = FunctionTable(image)
    found = strings.search(image, arguments.needle, limit=arguments.limit, exact=arguments.exact)

    for entry in found:
        print(entry)
        if arguments.users:
            for usage in strings.users(image, table, entry, limit=8):
                print(f"      {usage}")

    print(f"\n{len(found)} strings matched", file=sys.stderr)
    return 0


def command_xrefs(image: Image, arguments) -> int:
    table = FunctionTable(image)
    target = arguments.rva

    references = rip_references(image, target, limit=arguments.limit)
    calls = call_sites(image, target, limit=arguments.limit)

    for reference in references + calls:
        owner = table.start_of(reference.site)
        where = f"{owner:#010x}" if owner is not None else "outside any function"
        print(f"  {reference}   in {where}")

    print(f"\n{len(references)} data references, {len(calls)} calls", file=sys.stderr)
    return 0


def command_func(image: Image, arguments) -> int:
    table = FunctionTable(image)
    function = table.containing(arguments.rva)

    if function is None:
        print(f"{arguments.rva:#x} is not inside any function")
        return 1

    print(f"  start {function.start:#010x}")
    print(f"  end   {function.end:#010x}")
    print(f"  size  {function.size} bytes")

    for slot in vtable_containing(image, function.start)[:8]:
        print(f"  {slot}")

    return 0


def command_disasm(image: Image, arguments) -> int:
    """A listing of a stretch of code, with RIP-relative operands resolved."""
    start = arguments.rva
    end = arguments.end
    count = arguments.count

    if arguments.whole:
        function = FunctionTable(image).containing(start)
        if function is None:
            print(f"{start:#x} is not inside any function")
            return 1
        start, end, count = function.start, function.end, None
        print(f"  {function.start:#010x}..{function.end:#010x}  ({function.size} bytes)\n")
    elif end is None and count is None:
        # Neither bound would run to the end of the image. Pick the smaller
        # default rather than printing 120 MB of listing.
        count = 32

    for line in disassemble(image, start, end=end, count=count):
        print(line)

    return 0


def command_slot(image: Image, arguments) -> int:
    """Which virtual table a function sits in, and where."""
    table = FunctionTable(image)
    index = ReferenceIndex(image)
    print(f"  reference index: {len(index)} addresses named by code", file=sys.stderr)

    for rva in arguments.rva:
        function = table.start_of(rva) or rva
        slots = vtable_slots(image, index, function)

        if not slots:
            print(f"{function:#010x}  not in any virtual table")
            continue

        for slot in slots:
            print(f"{function:#010x}  {slot}")

    return 0


def command_dump(image: Image, arguments) -> int:
    """Dumps a virtual table, naming entries whose address is already known."""
    table = FunctionTable(image)
    known = {value: name for name, value in (entry.split("=") for entry in arguments.name)}

    text = image.text
    for index in range(arguments.limit):
        slot = arguments.rva + index * 8
        if not image.is_valid(slot):
            break

        target = image.va_to_rva(image.u64(slot))
        if not text.contains(target):
            break

        function = table.at(target)
        label = known.get(f"{target:#x}", "")
        size = f"{function.size:>6} bytes" if function else "  not a function start"
        print(f"  [{index:>3}] {target:#010x} {size}  {label}")

    return 0


def command_sig(image: Image, arguments) -> int:
    table = FunctionTable(image)
    start = table.start_of(arguments.rva) if arguments.whole else arguments.rva

    if start is None:
        start = arguments.rva
    if start != arguments.rva:
        print(f"  anchoring at function start {start:#x}", file=sys.stderr)

    result = signature.build(image, start, minimum=arguments.minimum)
    print(result)
    return 0 if result.is_unique else 1


def command_vtable(image: Image, arguments) -> int:
    table = FunctionTable(image)
    text = image.text

    for index in range(arguments.limit):
        slot = arguments.rva + index * 8
        if not image.is_valid(slot):
            break

        target = image.va_to_rva(image.u64(slot))
        if not text.contains(target):
            break

        function = table.at(target)
        size = f"{function.size} bytes" if function else "not a function start"
        print(f"  [{index:>3}] {target:#010x}   {size}")

    return 0


def command_coverage(image: Image, arguments) -> int:
    catalogue = Catalogue()
    release = arguments.release or image.release()

    try:
        profile = Profile.load(release)
    except FileNotFoundError:
        print(f"no profile for {release}")
        return 1

    print(f"catalogue: {len(catalogue)} symbols; profile {release}: {profile.entry_count()}\n")

    missing = 0
    for entry in catalogue:
        if entry.is_address:
            present = entry.name in profile.addresses.get(entry.kind, {})
        else:
            present = entry.name in profile.numbers.get(entry.kind, {})

        if not present:
            missing += 1
            print(f"  missing  [{entry.kind}] {entry.name}")

    print(f"\n{len(catalogue) - missing}/{len(catalogue)} covered")
    return 0 if missing == 0 else 1


def command_verify(image: Image, arguments) -> int:
    release = arguments.release or image.release()

    try:
        profile = Profile.load(release)
    except FileNotFoundError:
        print(f"no profile for {release}")
        return 1

    # The stated address only means anything on the build it was recorded on.
    # Anywhere else, a signature landing somewhere new is the whole point.
    same_build = image.release() == profile.version
    if not same_build:
        print(f"  checking {profile.version} signatures against {image.release()}\n")

    failures = 0
    for kind in ("function", "global"):
        for name, entry in sorted(profile.addresses.get(kind, {}).items()):
            if not entry.pattern:
                where = f"{entry.rva:#x}" if entry.rva is not None else "nothing"
                note = "" if same_build else "  (offset only; cannot carry to another build)"
                print(f"  --   {name}: no signature, stated {where}{note}")
                failures += not same_build
                continue

            ok, verdict = signature.verify(
                image, entry.pattern, entry.rva if same_build else None
            )
            failures += not ok
            print(f"  {'ok  ' if ok else 'FAIL'} {name}: {verdict}")

    print(f"\n{failures} signature(s) need attention")
    return 0 if failures == 0 else 1


def command_components(image: Image, arguments) -> int:
    """Which ECS components this build carries, by the hash of their names."""
    names = arguments.name or list(CANDIDATES)
    sightings = survey(image, names)

    for sighting in sightings:
        print(sighting)
        if arguments.sites and sighting.is_present:
            for site in lookup_sites(image, sighting.name, limit=arguments.limit):
                print(f"        {site:#010x}")

    present = sum(sighting.is_present for sighting in sightings)
    print(f"\n{present}/{len(sightings)} present in {image.release()}", file=sys.stderr)
    return 0 if present else 1


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(prog="violence", description=__doc__)
    parser.add_argument("--exe", help="path to Minecraft.Windows.exe")
    parser.add_argument(
        "--version", metavar="RELEASE",
        help="pick an installed game by release, e.g. 1.21.50")
    subcommands = parser.add_subparsers(dest="command", required=True)

    subcommands.add_parser("info", help="image layout and version").set_defaults(
        handler=command_info
    )

    names = subcommands.add_parser("names", help="function names recovered from RTTI")
    names.add_argument("needle", nargs="?", default="")
    names.add_argument("--all", action="store_true", help="include vendored libraries")
    names.add_argument("--limit", type=int, default=60)
    names.set_defaults(handler=command_names)

    locate = subcommands.add_parser("locate", help="try to find a named function's address")
    locate.add_argument("name")
    locate.set_defaults(handler=command_locate)

    string = subcommands.add_parser("strings", help="find string literals")
    string.add_argument("needle")
    string.add_argument("--exact", action="store_true")
    string.add_argument("--users", action="store_true", help="show referencing functions")
    string.add_argument("--limit", type=int, default=32)
    string.set_defaults(handler=command_strings)

    xrefs = subcommands.add_parser("xrefs", help="code referring to an address")
    xrefs.add_argument("rva", type=_number)
    xrefs.add_argument("--limit", type=int, default=32)
    xrefs.set_defaults(handler=command_xrefs)

    func = subcommands.add_parser("func", help="function bounds and vtable membership")
    func.add_argument("rva", type=_number)
    func.set_defaults(handler=command_func)

    disasm = subcommands.add_parser("disasm", help="disassemble a stretch of code")
    disasm.add_argument("rva", type=_number)
    disasm.add_argument("--count", type=int, help="stop after this many instructions")
    disasm.add_argument("--end", type=_number, help="stop at this address")
    disasm.add_argument(
        "--whole", action="store_true", help="listing of the whole containing function"
    )
    disasm.set_defaults(handler=command_disasm)

    slot = subcommands.add_parser("slot", help="which virtual table a function sits in")
    slot.add_argument("rva", type=_number, nargs="+")
    slot.set_defaults(handler=command_slot)

    dump = subcommands.add_parser("dump", help="dump a virtual table by address")
    dump.add_argument("rva", type=_number)
    dump.add_argument("--limit", type=int, default=64)
    dump.add_argument(
        "--name", action="append", default=[],
        help="label a known entry, as 0xADDR=Name; may be repeated")
    dump.set_defaults(handler=command_dump)

    sig = subcommands.add_parser("sig", help="generate a unique signature")
    sig.add_argument("rva", type=_number)
    sig.add_argument("--minimum", type=int, default=12, help="minimum signature length")
    sig.add_argument(
        "--whole", action="store_true", help="anchor at the containing function's start"
    )
    sig.set_defaults(handler=command_sig)

    vtable = subcommands.add_parser("vtable", help="dump a virtual table")
    vtable.add_argument("rva", type=_number)
    vtable.add_argument("--limit", type=int, default=64)
    vtable.set_defaults(handler=command_vtable)

    coverage = subcommands.add_parser("coverage", help="catalogue entries a profile is missing")
    coverage.add_argument("--release")
    coverage.set_defaults(handler=command_coverage)

    verify = subcommands.add_parser("verify", help="check a profile against the binary")
    verify.add_argument("--release")
    verify.set_defaults(handler=command_verify)

    components = subcommands.add_parser(
        "components", help="which ECS components this build carries")
    components.add_argument(
        "name", nargs="*",
        help="component type names; the known list is used when none are given")
    components.add_argument(
        "--sites", action="store_true", help="print where each hash is loaded")
    components.add_argument("--limit", type=int, default=8)
    components.set_defaults(handler=command_components)

    return parser


def _print_utf8() -> None:
    """Stops a Windows console codepage from killing a listing.

    Strings recovered from the binary are bytes, and plenty of them are not
    representable in whatever legacy codepage the console happens to be set
    to — cp1251 here. Python's default is to raise, which loses the whole
    listing over one annotation; replacing the character loses the character.
    """
    for stream in (sys.stdout, sys.stderr):
        if hasattr(stream, "reconfigure"):
            stream.reconfigure(encoding="utf-8", errors="replace")


def main(argv: list[str] | None = None) -> int:
    _print_utf8()
    arguments = build_parser().parse_args(argv)

    try:
        image = open_image(arguments.exe, arguments.version)
    except (FileNotFoundError, ValueError) as error:
        print(f"error: {error}", file=sys.stderr)
        return 2

    return arguments.handler(image, arguments)


if __name__ == "__main__":
    raise SystemExit(main())
