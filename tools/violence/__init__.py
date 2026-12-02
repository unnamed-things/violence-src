"""Tooling that reads the game binary and writes the client's symbol profiles.

The package is deliberately independent of IDA: IDA Free disables batch
scripting, and a plain PE reader is fast enough to index the whole 125 MB
binary in seconds. `violence.ida` adds the extra information IDA has when the
tools happen to be run inside it.

Typical use:

    python -m violence info
    python -m violence classes GameMode
    python -m violence vtable GameMode
    python -m violence sig 0x9c1700
    python -m violence verify 1.21.50
"""

from .image import Image, Section, open_image
from .rtti import ClassInfo, RttiIndex, undecorate

__all__ = ["ClassInfo", "Image", "RttiIndex", "Section", "open_image", "undecorate"]
