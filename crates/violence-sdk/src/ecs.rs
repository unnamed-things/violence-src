//! The game's entity-component system, read without disturbing it.
//!
//! From 1.21 an actor holds almost none of its own state. Position, velocity,
//! rotation and the rest live in components owned by an `entt` registry, and
//! the actor carries only an [`EntityContext`] — a registry and an id — with
//! which to ask for them.
//!
//! Every component lookup the game compiles has the same shape, and this
//! module is a transcription of it rather than a reimplementation of `entt`
//! from its source:
//!
//! ```text
//!   mov  rcx, [ctx]        ; the EntityRegistry
//!   add  rcx, 0x30         ; -> its pool map
//!   mov  edx, 0x0ec93c91   ; the component's type id
//!   call assure            ; -> the storage for that type
//!   and  r8d, 0x3ffff      ; entity index
//!   shr  r8, 0xb           ; -> sparse page
//!   ...
//! ```
//!
//! Two deliberate differences from what the game does:
//!
//! * The pool is *found*, never created. The game's own helper is `assure`,
//!   which allocates a storage when the type has none; a client that called it
//!   would add pools to the game's registry as a side effect of asking a
//!   question. Only its search half is reproduced here.
//! * Every dereference is page-guarded. The chain is five pointers deep and a
//!   single wrong offset would otherwise be a crash in somebody's game rather
//!   than a `None`.
//!
//! # Adding a component
//!
//! Declare the layout and name it. Nothing else is version-specific:
//!
//! ```ignore
//! #[repr(C)]
//! #[derive(Clone, Copy)]
//! pub struct OnGroundFlagComponent(pub u8);
//!
//! // SAFETY: the name is what MSVC spells in `__FUNCSIG__`, and the struct
//! // is the layout the game allocates.
//! unsafe impl Component for OnGroundFlagComponent {
//!     const TYPE_NAME: &'static str = "struct OnGroundFlagComponent";
//! }
//! ```

use violence_core::math::{Aabb, Vec2, Vec3};
use violence_memory::{read_value, Address};
use violence_symbols::catalogue::field;
use violence_symbols::{FieldSymbol, SymbolId, SymbolTable};

/// Everything that has to resolve before a component can be reached.
///
/// A module that reads state through the component system declares this as one
/// of its routes rather than listing the offsets itself, so that a build which
/// moves one of them switches off exactly the modules that depended on it —
/// and so that adding a link to the chain is a change in one place.
pub const ROUTE: &[SymbolId] = &[
    field::ACTOR_ENTITY_CONTEXT.id(),
    field::ENTT_REGISTRY_POOLS.id(),
    field::ENTT_POOL_MAP_BUCKETS_BEGIN.id(),
    field::ENTT_POOL_MAP_BUCKETS_END.id(),
    field::ENTT_POOL_MAP_NODES_BEGIN.id(),
    field::ENTT_POOL_MAP_NODES_END.id(),
    field::ENTT_STORAGE_SPARSE_BEGIN.id(),
    field::ENTT_STORAGE_SPARSE_END.id(),
    field::ENTT_STORAGE_DENSE_CHUNKS.id(),
];

/// Bits of an entity that are its index; the rest are its version.
///
/// `EntityIdTraits::entity_mask`. The game's lookups `and` with this constant
/// before doing anything else, and a reference client states the same value.
const ENTITY_MASK: u32 = 0x0003_FFFF;

/// Entities per page of a storage's sparse array — `page_size` in the traits.
///
/// Appears in the code as `shr r8, 0xb` for the page and `and edx, 0x7ff` for
/// the slot within it, so the two are the halves of one constant.
const SPARSE_PAGE: u32 = 2048;

/// Components per chunk of a storage's dense array.
///
/// `component_traits::page_size`, which is `128` for any component that is not
/// an empty struct. In the code: `shr rdx, 7` and `and ecx, 0x7f`.
const DENSE_CHUNK: u32 = 128;

/// Bytes per entry in the pool map: `{ next, type id, storage* }` plus the
/// other half of the `shared_ptr`. The code indexes with `shl rax, 5`.
const NODE_STRIDE: usize = 0x20;

/// Offset of a node's type id, and of the storage pointer beside it.
const NODE_KEY: usize = 0x08;
const NODE_VALUE: usize = 0x10;

/// A node index meaning "no more entries in this bucket".
const NO_NODE: usize = usize::MAX;

/// Inside an `EntityContext`: the owning registry, the `entt` registry within
/// it, and the entity.
///
/// Three fields with nothing between them, which is why they are constants
/// here rather than profile entries — there is no room for a build to disagree
/// without the struct becoming something else entirely. That they are right is
/// checked at runtime by [`EntityContext::is_consistent`], which is only true
/// if the second field really is the first plus the pool map's offset.
const CONTEXT_REGISTRY: usize = 0x00;
const CONTEXT_ENTT_REGISTRY: usize = 0x08;
const CONTEXT_ENTITY: usize = 0x10;

/// The identifier `entt` gives a component type.
///
/// It is the FNV-1a hash of the type's name as MSVC spells it, computed at
/// compile time on both sides — so the value a Rust `const` produces here is
/// bit-for-bit the immediate the game's code carries. That is the whole reason
/// this works without a per-version signature for every component.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ComponentId(u32);

impl ComponentId {
    /// FNV-1a's 32-bit offset basis and prime, which is what `entt` uses when
    /// its `id_type` is `uint32_t` — the default, and what this game builds.
    const BASIS: u32 = 0x811C_9DC5;
    const PRIME: u32 = 0x0100_0193;

    /// Hashes a type name the way `entt::type_hash` does.
    ///
    /// `name` must be the spelling MSVC puts in `__FUNCSIG__`, which keeps the
    /// `struct` or `class` keyword: `"struct StateVectorComponent"`, not
    /// `"StateVectorComponent"`. Getting that wrong yields a hash that matches
    /// no pool, so the mistake shows up as a missing component rather than as
    /// a wrong one.
    pub const fn of(name: &str) -> Self {
        let bytes = name.as_bytes();
        let mut hash = Self::BASIS;
        let mut index = 0;

        while index < bytes.len() {
            hash = (hash ^ bytes[index] as u32).wrapping_mul(Self::PRIME);
            index += 1;
        }

        Self(hash)
    }

    pub const fn get(self) -> u32 {
        self.0
    }
}

/// A component the client knows the layout of.
///
/// # Safety
///
/// `TYPE_NAME` must name the type the game allocates in that pool, and the
/// implementing struct must have that type's exact layout and size — the size
/// is the stride the dense array is indexed with, so a wrong one reads a
/// neighbouring component rather than failing.
pub unsafe trait Component: Copy {
    /// The type's name as MSVC spells it, including `struct` or `class`.
    const TYPE_NAME: &'static str;

    /// What `entt` will have keyed the pool on. Never overridden.
    const ID: ComponentId = ComponentId::of(Self::TYPE_NAME);
}

/// An entity, as the registry identifies one.
///
/// The low bits are an index into the sparse array and the high bits a
/// version, which is how a recycled id is told from the one it replaced.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EntityId(u32);

impl EntityId {
    pub const fn new(raw: u32) -> Self {
        Self(raw)
    }

    pub const fn get(self) -> u32 {
        self.0
    }

    /// The part that indexes the sparse array.
    const fn index(self) -> u32 {
        self.0 & ENTITY_MASK
    }

    /// The part that says which generation of that index this is.
    const fn version(self) -> u32 {
        self.0 & !ENTITY_MASK
    }
}

/// Position, previous position and velocity — the actor's movement state.
///
/// `sizeof` is `0x24`, which is both what a reference client asserts and what
/// the game's own dense-array indexing computes.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct StateVectorComponent {
    pub position: Vec3,
    pub previous_position: Vec3,
    pub velocity: Vec3,
}

// SAFETY: the name is MSVC's spelling of the type the game stores in this
// pool, and the three vectors are its layout — corroborated by the 0x24 stride
// the game's own lookup computes.
unsafe impl Component for StateVectorComponent {
    const TYPE_NAME: &'static str = "struct StateVectorComponent";
}

/// Head rotation, in degrees.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ActorRotationComponent {
    pub pitch: f32,
    pub yaw: f32,
    pub previous_pitch: f32,
    pub previous_yaw: f32,
}

// SAFETY: as above; the name is the one the game's lookups hash.
unsafe impl Component for ActorRotationComponent {
    const TYPE_NAME: &'static str = "struct ActorRotationComponent";
}

/// Standing on a block.
///
/// A tag: the type is empty, so `entt` stores nothing per entity and having
/// the component *is* the flag. Ask [`EntityContext::has`], never
/// [`EntityContext::read`] — there is no dense array behind an empty type, so
/// the address a read would compute means nothing.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OnGroundFlagComponent;

// SAFETY: the name is MSVC's spelling, and the type is empty exactly as the
// game's is — a reference client asserts `sizeof == 1`, which is what C++
// gives an empty struct and what Rust gives a unit struct.
unsafe impl Component for OnGroundFlagComponent {
    const TYPE_NAME: &'static str = "struct OnGroundFlagComponent";
}

/// The position the renderer draws the entity at.
///
/// Interpolated between ticks, so it is where the entity *appears* rather than
/// where the simulation last put it — which is the one to draw a box around.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct RenderPositionComponent {
    pub position: Vec3,
}

// SAFETY: one `Vec3`, twelve bytes, which is the stride the game's own dense
// indexing computes (`lea rcx,[rcx+rcx*2]` then `lea rsi,[rax+rcx*4]`).
unsafe impl Component for RenderPositionComponent {
    const TYPE_NAME: &'static str = "struct RenderPositionComponent";
}

/// The entity's hitbox, and the width and height it was built from.
///
/// Named `AABBShapeComponent` in the game; spelled here the way Rust spells
/// acronyms, with the game's spelling kept where it matters — in the hash.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct AabbShapeComponent {
    pub bounds: Aabb,
    /// `{ width, height }`, before the box was placed in the world.
    pub size: Vec2,
}

// SAFETY: two `Vec3` and a `Vec2` is 0x20, which is the stride the game
// indexes this pool with (`shl rdi, 5`) and what a reference client asserts.
unsafe impl Component for AabbShapeComponent {
    const TYPE_NAME: &'static str = "struct AABBShapeComponent";
}

/// The id the client and server use for this entity while the world is loaded.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RuntimeIdComponent {
    pub id: i64,
}

// SAFETY: one `int64_t`, and the game writes this pool with `mov [rax+rdx*8]`
// — an eight-byte stride, matching a reference client's assertion.
unsafe impl Component for RuntimeIdComponent {
    const TYPE_NAME: &'static str = "struct RuntimeIDComponent";
}

/// How the game classifies what an entity is allowed to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GameType {
    Survival,
    Creative,
    Adventure,
    SurvivalSpectator,
    CreativeSpectator,
    /// Whatever the world's default is; resolved elsewhere.
    Default,
    Spectator,
}

impl GameType {
    /// Interprets the number the component holds.
    ///
    /// `None` for anything the game did not define, because the component is
    /// read out of live memory and a Rust `enum` holding an undefined
    /// discriminant is undefined behaviour rather than a surprise.
    pub const fn from_raw(raw: i32) -> Option<Self> {
        match raw {
            0 => Some(Self::Survival),
            1 => Some(Self::Creative),
            2 => Some(Self::Adventure),
            3 => Some(Self::SurvivalSpectator),
            4 => Some(Self::CreativeSpectator),
            5 => Some(Self::Default),
            6 => Some(Self::Spectator),
            _ => None,
        }
    }

    /// Whether the entity is watching rather than playing, and so is not worth
    /// aiming at or drawing.
    pub const fn is_spectating(self) -> bool {
        matches!(self, Self::Spectator | Self::SurvivalSpectator | Self::CreativeSpectator)
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::Survival => "Survival",
            Self::Creative => "Creative",
            Self::Adventure => "Adventure",
            Self::SurvivalSpectator => "Survival spectator",
            Self::CreativeSpectator => "Creative spectator",
            Self::Default => "Default",
            Self::Spectator => "Spectator",
        }
    }
}

/// The entity's game mode, as the number the game stores.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ActorGameTypeComponent {
    /// The raw `GameType` enumerator. Read it through [`Self::game_type`].
    pub raw: i32,
}

impl ActorGameTypeComponent {
    pub const fn game_type(self) -> Option<GameType> {
        GameType::from_raw(self.raw)
    }
}

// SAFETY: a four-byte `enum class GameType : int`, which is the stride the
// game indexes this pool with (`lea rax,[rax+rdx*4]`).
unsafe impl Component for ActorGameTypeComponent {
    const TYPE_NAME: &'static str = "struct ActorGameTypeComponent";
}

/// The registry an entity belongs to, and which entity it is.
///
/// This is the `EntityContext` embedded in every actor: two pointers and an
/// id. Constructing one asserts nothing — every read through it is checked.
#[derive(Debug, Clone, Copy)]
pub struct EntityContext<'a> {
    address: Address,
    symbols: &'a SymbolTable,
}

impl<'a> EntityContext<'a> {
    /// Wraps the address of an `EntityContext`.
    pub fn new(address: Address, symbols: &'a SymbolTable) -> Self {
        Self { address, symbols }
    }

    pub fn address(self) -> Address {
        self.address
    }

    /// The entity this context refers to.
    pub fn entity(self) -> Option<EntityId> {
        read_value::<u32>(self.address.field(CONTEXT_ENTITY)).map(EntityId::new)
    }

    /// The map from type id to storage, which every lookup starts at.
    fn pools(self) -> Option<Address> {
        let registry = read_value::<Address>(self.address.field(CONTEXT_REGISTRY))?;
        let offset = self.symbols.field(field::ENTT_REGISTRY_POOLS)?;
        (!registry.is_null()).then(|| registry.field(offset))
    }

    /// Whether the two pointers in the context agree about where the registry
    /// is.
    ///
    /// The context holds the owning `EntityRegistry` and, separately, the
    /// `entt` registry inside it — so the second must be the first plus the
    /// offset of that member. Nothing else in the process has any reason to
    /// satisfy that, which makes it a sharp check that the context really is
    /// one and that the offset is right for this build.
    pub fn is_consistent(self) -> bool {
        let Some(pools) = self.pools() else {
            return false;
        };
        let Some(entt) = read_value::<Address>(self.address.field(CONTEXT_ENTT_REGISTRY)) else {
            return false;
        };

        entt == pools
    }

    /// Finds the component of type `C` this entity has, if it has one.
    ///
    /// `None` covers every way this can come up empty and does not
    /// distinguish them: no such pool, no such entity in it, an offset that
    /// did not resolve, or memory that turned out not to be readable.
    pub fn component<C: Component>(self) -> Option<Address> {
        let storage = self.storage(C::ID)?;
        let index = self.dense_index(storage)?;

        let chunks = self.pointer_at(storage, field::ENTT_STORAGE_DENSE_CHUNKS)?;
        let chunk = read_value::<Address>(chunks.field(
            (index / DENSE_CHUNK) as usize * core::mem::size_of::<usize>(),
        ))?;

        if chunk.is_null() {
            return None;
        }

        Some(chunk.field((index % DENSE_CHUNK) as usize * core::mem::size_of::<C>()))
    }

    /// Reads a copy of the component of type `C`.
    pub fn read<C: Component>(self) -> Option<C> {
        read_value::<C>(self.component::<C>()?)
    }

    /// Whether this entity carries a component of type `C`.
    ///
    /// The only way to ask about a tag — a component whose type is empty and
    /// which therefore stores nothing to read back.
    pub fn has<C: Component>(self) -> bool {
        self.storage(C::ID).and_then(|storage| self.dense_index(storage)).is_some()
    }

    /// Walks the pool map's hash table for the storage keyed on `id`.
    ///
    /// The search half of the game's `assure`, and only that half: a type with
    /// no pool yields `None` here, where the game would create one.
    fn storage(self, id: ComponentId) -> Option<Address> {
        let pools = self.pools()?;

        let buckets = self.pointer_at(pools, field::ENTT_POOL_MAP_BUCKETS_BEGIN)?;
        let buckets_end = self.pointer_at(pools, field::ENTT_POOL_MAP_BUCKETS_END)?;
        let nodes = self.pointer_at(pools, field::ENTT_POOL_MAP_NODES_BEGIN)?;
        let nodes_end = self.pointer_at(pools, field::ENTT_POOL_MAP_NODES_END)?;

        let node_count = nodes_end.get().checked_sub(nodes.get())? / NODE_STRIDE;
        let count = buckets_end.get().checked_sub(buckets.get())? / core::mem::size_of::<usize>();
        if !count.is_power_of_two() {
            // The probe below masks rather than divides, which is only the
            // same thing for a power-of-two table. A count that is not one
            // means this is not the structure the offsets claim.
            return None;
        }

        // `and rcx, r8` in the game: the key is its own hash, so the bucket is
        // the low bits of the type id.
        let bucket = id.get() as usize & (count - 1);
        let mut node = read_value::<usize>(buckets.field(bucket * core::mem::size_of::<usize>()))?;

        // Bounded by the node count twice over: the loop cannot spin on a
        // circular `next` chain, and no step of it can leave the array.
        for _ in 0..node_count {
            if node == NO_NODE || node >= node_count {
                return None;
            }

            let entry = nodes.field(node * NODE_STRIDE);
            if read_value::<u32>(entry.field(NODE_KEY))? == id.get() {
                let storage = read_value::<Address>(entry.field(NODE_VALUE))?;
                return (!storage.is_null()).then_some(storage);
            }

            node = read_value::<usize>(entry)?;
        }

        None
    }

    /// Turns this entity into its slot in a storage's dense array.
    ///
    /// The sparse array is paged, so the entity's index selects a page and
    /// then a slot within it. What comes back is the entity as the storage
    /// last saw it: its version has to match, or the slot belongs to an
    /// earlier entity that happened to reuse the index.
    fn dense_index(self, storage: Address) -> Option<u32> {
        let entity = self.entity()?;

        let pages = self.pointer_at(storage, field::ENTT_STORAGE_SPARSE_BEGIN)?;
        let pages_end = self.pointer_at(storage, field::ENTT_STORAGE_SPARSE_END)?;

        let page = entity.index() / SPARSE_PAGE;
        let available =
            pages_end.get().checked_sub(pages.get())? / core::mem::size_of::<usize>();
        if page as usize >= available {
            return None;
        }

        let slots =
            read_value::<Address>(pages.field(page as usize * core::mem::size_of::<usize>()))?;
        if slots.is_null() {
            return None;
        }

        let slot = entity.index() % SPARSE_PAGE;
        let stored = read_value::<u32>(slots.field(slot as usize * core::mem::size_of::<u32>()))?;

        // `xor` the versions and reject anything that spills into the version
        // bits — exactly the game's `cmp ebx, 0x3ffff; jae`. A stale slot
        // fails here, which is the point.
        if (entity.version() ^ stored) > ENTITY_MASK {
            return None;
        }

        Some(stored & ENTITY_MASK)
    }

    /// Reads the pointer a named offset within `object` holds.
    fn pointer_at(self, object: Address, symbol: FieldSymbol) -> Option<Address> {
        let offset = self.symbols.field(symbol)?;
        read_value::<Address>(object.field(offset))
    }
}

#[cfg(test)]
mod tests {
    use violence_core::version::Version;

    use super::*;

    fn symbols() -> SymbolTable {
        SymbolTable::empty(Version::release(1, 21, 50))
    }

    #[test]
    fn the_hash_is_the_one_the_game_carries() {
        // Every one of these was read back out of 1.21.50: the immediate in a
        // `mov edx, imm32` standing immediately before a pool lookup. The count
        // beside each is how many such sites the build has, which is what makes
        // a coincidence implausible.
        assert_eq!(StateVectorComponent::ID.get(), 0x0EC9_3C91); // 185 sites
        assert_eq!(ActorRotationComponent::ID.get(), 0xDC1E_21CE); // 63
        assert_eq!(OnGroundFlagComponent::ID.get(), 0xC3E2_99A3); // 98
        assert_eq!(RenderPositionComponent::ID.get(), 0xD4E8_F36E); // 9
        assert_eq!(AabbShapeComponent::ID.get(), 0x1B10_C9F2); // 79
        assert_eq!(RuntimeIdComponent::ID.get(), 0x3CA1_1414); // 6
        assert_eq!(ActorGameTypeComponent::ID.get(), 0xAFCB_ABDE); // 14
    }

    #[test]
    fn the_keyword_is_part_of_the_name() {
        // MSVC's `__FUNCSIG__` keeps it, so dropping it silently produces a
        // hash that matches nothing.
        assert_ne!(
            ComponentId::of("struct StateVectorComponent"),
            ComponentId::of("StateVectorComponent")
        );
    }

    #[test]
    fn the_hash_is_fnv_1a() {
        // The empty string is the bare offset basis, and one byte is one
        // round — the two cases that pin the constants.
        assert_eq!(ComponentId::of("").get(), 0x811C_9DC5);
        assert_eq!(ComponentId::of("a").get(), 0xE40C_292C);
    }

    #[test]
    fn the_components_are_the_size_the_game_allocates() {
        // Each of these is the stride the game's own dense-array indexing
        // computes for that pool, so a mismatch here reads a neighbouring
        // component rather than failing.
        assert_eq!(core::mem::size_of::<StateVectorComponent>(), 0x24);
        assert_eq!(core::mem::size_of::<ActorRotationComponent>(), 0x10);
        assert_eq!(core::mem::size_of::<RenderPositionComponent>(), 0x0c);
        assert_eq!(core::mem::size_of::<AabbShapeComponent>(), 0x20);
        assert_eq!(core::mem::size_of::<RuntimeIdComponent>(), 0x08);
        assert_eq!(core::mem::size_of::<ActorGameTypeComponent>(), 0x04);
    }

    #[test]
    fn a_game_type_the_game_does_not_define_is_not_invented() {
        assert_eq!(GameType::from_raw(0), Some(GameType::Survival));
        assert_eq!(GameType::from_raw(6), Some(GameType::Spectator));
        assert_eq!(GameType::from_raw(7), None);
        assert_eq!(GameType::from_raw(-1), None);
    }

    #[test]
    fn every_spectating_mode_says_it_is_spectating() {
        for mode in [
            GameType::Spectator,
            GameType::SurvivalSpectator,
            GameType::CreativeSpectator,
        ] {
            assert!(mode.is_spectating(), "{}", mode.name());
        }

        for mode in [GameType::Survival, GameType::Creative, GameType::Adventure] {
            assert!(!mode.is_spectating(), "{}", mode.name());
        }
    }

    #[test]
    fn an_entity_splits_into_an_index_and_a_version() {
        let entity = EntityId::new(0x0004_0007);

        assert_eq!(entity.index(), 7);
        assert_eq!(entity.version(), 0x0004_0000);
    }

    #[test]
    fn nothing_is_dereferenced_without_the_offsets() {
        // With no profile every field lookup fails, so a context over an
        // address that is not one must come back empty rather than read it.
        let symbols = symbols();
        let context = EntityContext::new(Address::new(0x1234), &symbols);

        assert!(context.component::<StateVectorComponent>().is_none());
        assert!(context.read::<StateVectorComponent>().is_none());
        assert!(!context.is_consistent());
    }

    #[test]
    fn a_context_over_unmapped_memory_yields_nothing() {
        let symbols = symbols();
        let context = EntityContext::new(Address::new(0x10), &symbols);

        assert!(context.entity().is_none());
        assert!(context.component::<ActorRotationComponent>().is_none());
    }
}
