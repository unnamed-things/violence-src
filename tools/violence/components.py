"""Which entity components a build has, asked by their hashes.

`entt` keys a component's pool on `type_hash<T>`, which under MSVC is the
FNV-1a hash of the type's `__FUNCSIG__` spelling. That makes a component's
identity a 32-bit constant computable without ever opening the binary — and
every lookup the game compiles loads that constant into `edx` immediately
before calling the pool lookup:

    mov  edx, 0x0ec93c91      ; type_hash<StateVectorComponent>
    call assure

So "does this build have this component, spelled this way?" is answerable by
counting `mov edx, imm32` for the hash. A hit is strong evidence: a 32-bit
immediate agreeing with a name nobody guessed is not a coincidence, and `edx`
is the register the lookup takes its key in. A miss means either the component
is gone or the spelling is wrong, and the two are not distinguishable from
here.

The keyword matters. MSVC's `__FUNCSIG__` keeps it, so the name to hash is
`"struct StateVectorComponent"` — dropping it yields a hash that matches
nothing, which is a miss rather than a wrong answer.
"""

from __future__ import annotations

from dataclasses import dataclass

from .image import Image

FNV_BASIS = 0x811C9DC5
FNV_PRIME = 0x01000193

#: `mov edx, imm32`, the instruction the pool key arrives in.
MOV_EDX = 0xBA

#: Components the reference clients name, in the order a reader wants them:
#: movement first, then identity, then the rest. Nothing here is assumed to
#: exist on any particular build — that is the question this module answers.
CANDIDATES = (
    "StateVectorComponent",
    "RenderPositionComponent",
    "ActorRotationComponent",
    "MobBodyRotationComponent",
    "OnGroundFlagComponent",
    "MoveInputComponent",
    "AABBShapeComponent",
    "RuntimeIDComponent",
    "ActorUniqueIDComponent",
    "ActorGameTypeComponent",
    "ActorTypeComponent",
    "ActorDataFlagComponent",
    "ActorDefinitionIdentifierComponent",
    "ActorEquipmentComponent",
    "ActorOwnerComponent",
    "AttributesComponent",
    "MobEffectsComponent",
    "SynchedActorDataComponent",
)


def hash_of(name: str) -> int:
    """`entt::type_hash<T>` for a 32-bit `id_type`, which is what this game builds."""
    value = FNV_BASIS
    for byte in name.encode():
        value = ((value ^ byte) * FNV_PRIME) & 0xFFFFFFFF
    return value


def spelling(name: str) -> str:
    """The name as MSVC writes it, unless the caller already spelled it out."""
    return name if name.startswith(("struct ", "class ")) else f"struct {name}"


@dataclass(frozen=True)
class Sighting:
    """What the binary had to say about one component name."""

    name: str
    id: int
    #: Places the hash is loaded as a pool key.
    loads: int
    #: Places the four bytes occur at all, which is the load sites plus
    #: whatever else happens to spell them — a bound on the noise.
    occurrences: int

    @property
    def is_present(self) -> bool:
        return self.loads > 0

    def __str__(self) -> str:
        verdict = f"{self.loads:>5} lookups" if self.is_present else "     absent"
        noise = "" if self.loads == self.occurrences else f"  ({self.occurrences} raw)"
        return f"  {self.id:#010x}  {verdict}  {self.name}{noise}"


def survey(image: Image, names: tuple[str, ...] | list[str] = CANDIDATES) -> list[Sighting]:
    """Looks for every name's hash in the image's code."""
    text = image.text
    sightings = []

    for name in names:
        spelled = spelling(name)
        identifier = hash_of(spelled)
        immediate = identifier.to_bytes(4, "little")

        loads = image.find_all(bytes([MOV_EDX]) + immediate, text)
        occurrences = image.find_all(immediate, text)
        sightings.append(Sighting(spelled, identifier, len(loads), len(occurrences)))

    return sightings


def lookup_sites(image: Image, name: str, limit: int = 16) -> list[int]:
    """Where the hash for `name` is loaded, for reading the code around one."""
    immediate = hash_of(spelling(name)).to_bytes(4, "little")
    return image.find_all(bytes([MOV_EDX]) + immediate, image.text)[:limit]
