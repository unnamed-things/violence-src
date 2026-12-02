//! Entities, as seen from outside the game.
//!
//! An [`Actor`] is a borrowed view over a game object: an address plus the
//! symbol table that says what lives at which offset inside it. Nothing is
//! cached, because the game may move or free the object between frames, and
//! every accessor returns `Option` because a field offset that did not
//! resolve on this build genuinely is not knowable.
//!
//! Movement state has two homes. Up to 1.21 it sat in the actor at a fixed
//! offset; from 1.21 it lives in an entity-component system the actor merely
//! holds a handle to. The accessors here try the component first and fall back
//! to the offset, so a module asks for a position and never learns which build
//! it is running on.

use violence_core::math::{Aabb, Vec2, Vec3};
use violence_memory::Address;
use violence_symbols::catalogue::field;
use violence_symbols::{FieldSymbol, SymbolTable};

use crate::ecs::{
    AabbShapeComponent, ActorGameTypeComponent, ActorRotationComponent, EntityContext, GameType,
    OnGroundFlagComponent, RenderPositionComponent, RuntimeIdComponent, StateVectorComponent,
};

/// A borrowed view over an entity in the world.
#[derive(Debug, Clone, Copy)]
pub struct Actor<'a> {
    address: Address,
    symbols: &'a SymbolTable,
}

impl<'a> Actor<'a> {
    /// Wraps an address. The caller is asserting it points at a live entity.
    pub fn new(address: Address, symbols: &'a SymbolTable) -> Self {
        Self { address, symbols }
    }

    pub fn address(self) -> Address {
        self.address
    }

    pub fn is_null(self) -> bool {
        self.address.is_null()
    }

    /// The entity's handle on the component system, on builds that have one.
    pub fn entity_context(self) -> Option<EntityContext<'a>> {
        if self.address.is_null() {
            return None;
        }

        let offset = self.symbols.field(field::ACTOR_ENTITY_CONTEXT)?;
        Some(EntityContext::new(self.address.field(offset), self.symbols))
    }

    /// The entity's world position.
    pub fn position(self) -> Option<Vec3> {
        self.state_vector()
            .map(|state| state.position)
            .or_else(|| self.read_field(field::ACTOR_POSITION))
    }

    /// The entity's position on the previous tick.
    ///
    /// Only the component route has this; older builds kept no such field, so
    /// it is `None` there rather than a copy of the current position.
    pub fn previous_position(self) -> Option<Vec3> {
        self.state_vector().map(|state| state.previous_position)
    }

    /// The entity's velocity, in blocks per tick.
    pub fn velocity(self) -> Option<Vec3> {
        self.state_vector()
            .map(|state| state.velocity)
            .or_else(|| self.read_field(field::ACTOR_VELOCITY))
    }

    /// Head rotation as `{ pitch, yaw }`, in degrees.
    pub fn rotation(self) -> Option<Vec2> {
        self.entity_context()
            .and_then(EntityContext::read::<ActorRotationComponent>)
            .map(|rotation| Vec2::new(rotation.pitch, rotation.yaw))
            .or_else(|| self.read_field(field::ACTOR_ROTATION))
    }

    /// Whether the entity is standing on a block.
    ///
    /// The component form is a tag — the entity either carries it or does
    /// not — so there is nothing to read and no way for this to be unknown
    /// once the component system is reachable at all.
    pub fn is_on_ground(self) -> Option<bool> {
        if let Some(context) = self.entity_context().filter(|context| context.is_consistent()) {
            return Some(context.has::<OnGroundFlagComponent>());
        }

        let offset = self.symbols.field(field::ACTOR_ON_GROUND)?;
        // SAFETY: the address is a live entity per this type's contract, and
        // the offset came from a profile describing this build's layout.
        Some(unsafe { self.address.field(offset).read::<u8>() } != 0)
    }

    /// Movement state, from the component system.
    fn state_vector(self) -> Option<StateVectorComponent> {
        self.entity_context()?.read::<StateVectorComponent>()
    }

    /// Where the entity is drawn this frame, interpolated between ticks.
    ///
    /// This is the one to draw around: [`Self::position`] is where the last
    /// tick left the entity, which is up to a tick behind what the player sees.
    /// Only the component route has it.
    pub fn render_position(self) -> Option<Vec3> {
        self.entity_context()?.read::<RenderPositionComponent>().map(|render| render.position)
    }

    /// The entity's hitbox in world space.
    pub fn bounds(self) -> Option<Aabb> {
        self.entity_context()?.read::<AabbShapeComponent>().map(|shape| shape.bounds)
    }

    /// The entity's width and height, before the box was placed in the world.
    pub fn size(self) -> Option<Vec2> {
        self.entity_context()?.read::<AabbShapeComponent>().map(|shape| shape.size)
    }

    /// The id the client and server share for this entity while the world is
    /// loaded.
    pub fn runtime_id(self) -> Option<i64> {
        self.entity_context()?.read::<RuntimeIdComponent>().map(|runtime| runtime.id)
    }

    /// The entity's game mode, where it has one.
    ///
    /// `None` covers three things a caller treats alike: the entity is not a
    /// player, the component system is out of reach, or the stored number is
    /// not a mode the client knows.
    pub fn game_type(self) -> Option<GameType> {
        self.entity_context()?.read::<ActorGameTypeComponent>()?.game_type()
    }

    /// The unit vector the entity is looking along.
    pub fn look_direction(self) -> Option<Vec3> {
        self.rotation().map(Vec3::from_rotation)
    }

    /// Distance from this entity to a point, in blocks.
    pub fn distance_to(self, point: Vec3) -> Option<f32> {
        self.position().map(|position| position.distance_to(point))
    }

    /// Writes a new position. The game will correct anything the server
    /// rejects, so this is a request rather than a guarantee.
    ///
    /// # Safety
    /// The entity must still be alive, and no game thread may be reading its
    /// position concurrently — which in practice means calling this from a
    /// hook on the game's own tick.
    pub unsafe fn set_position(self, position: Vec3) -> bool {
        // The component route first, matching the read. Position is the
        // component's first field, so this leaves the previous position and
        // the velocity beside it untouched.
        if let Some(state) =
            self.entity_context().and_then(EntityContext::component::<StateVectorComponent>)
        {
            // SAFETY: delegated to this method's own contract. The address
            // came from the game's own dense array, so it is writable game
            // memory of at least this component's size.
            unsafe { state.write(position) };
            return true;
        }

        let Some(offset) = self.symbols.field(field::ACTOR_POSITION) else {
            return false;
        };

        // SAFETY: delegated to this method's own contract.
        unsafe { self.address.field(offset).write(position) };
        true
    }

    /// Reads a `T` at the offset a field symbol resolved to.
    ///
    /// Returns `None` both when the entity is null and when the field did not
    /// resolve on this build, because neither is a value the caller can use.
    fn read_field<T: Copy>(self, symbol: FieldSymbol) -> Option<T> {
        if self.address.is_null() {
            return None;
        }

        let offset = self.symbols.field(symbol)?;

        // SAFETY: the address is a live entity per this type's contract, and
        // the offset describes this build's layout.
        Some(unsafe { self.address.field(offset).read::<T>() })
    }
}

#[cfg(test)]
mod tests {
    use violence_core::version::Version;

    use super::*;

    #[test]
    fn a_null_actor_reads_nothing() {
        let symbols = SymbolTable::empty(Version::release(1, 21, 50));
        let actor = Actor::new(Address::NULL, &symbols);

        assert!(actor.is_null());
        assert!(actor.position().is_none());
        assert!(actor.rotation().is_none());
    }

    #[test]
    fn unresolved_fields_read_nothing_even_from_a_real_address() {
        // With no profile, every offset is unknown; the accessors must say so
        // rather than reading offset zero.
        let symbols = SymbolTable::empty(Version::release(1, 21, 50));
        let mut storage = [0_u8; 256];
        let actor = Actor::new(Address::from_ptr(&raw mut storage), &symbols);

        assert!(!actor.is_null());
        assert!(actor.position().is_none());
        assert!(actor.is_on_ground().is_none());
    }

    #[test]
    fn look_direction_follows_rotation() {
        let symbols = SymbolTable::empty(Version::release(1, 21, 50));
        let actor = Actor::new(Address::NULL, &symbols);

        // Without a resolved rotation there is no direction to report.
        assert!(actor.look_direction().is_none());
    }
}
