//! Routing events to the modules that asked for them.
//!
//! Dispatch is a table keyed by event type. At registration a module names the
//! events it handles; the dispatcher records a route holding the module's slot,
//! its priority, and a function that knows how to get from a `&mut dyn Module`
//! and a `&mut dyn Any` back to the concrete types. When an event fires, only
//! the modules that subscribed to *that* type are touched.
//!
//! The alternative — a trait with one method per event — would be simpler and
//! would put every event in this crate for ever. This way a module crate can
//! define its own event and dispatch it through the same table.

use core::any::{Any, TypeId};
use core::marker::PhantomData;
use std::collections::HashMap;

use crate::context::ClientContext;
use crate::event::{Event, Priority};
use crate::module::Module;

/// Handles one kind of event.
///
/// Implemented once per (module, event) pair. The `Module` bound means a
/// handler always belongs to something the registry knows about.
pub trait Handles<E: Event>: Module {
    fn handle(&mut self, event: &mut E, cx: &mut ClientContext<'_>);
}

/// Whether a route fires only while its module is switched on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Activity {
    /// The usual case: the module must be enabled and available.
    WhenEnabled,
    /// The route fires regardless, for modules that must observe the game
    /// even while switched off — a click counter, say, or the menu itself.
    Always,
}

/// The type-erased call into a module's handler.
type Invoke = fn(&mut dyn Module, &mut dyn Any, &mut ClientContext<'_>);

#[derive(Clone, Copy)]
struct Route {
    module: usize,
    priority: Priority,
    activity: Activity,
    invoke: Invoke,
}

/// Which module handles which event, in which order.
#[derive(Default)]
pub struct Dispatcher {
    routes: HashMap<TypeId, Vec<Route>>,
}

impl Dispatcher {
    pub fn new() -> Self {
        Self::default()
    }

    /// How many routes exist for one event type.
    pub fn route_count<E: Event>(&self) -> usize {
        self.routes.get(&TypeId::of::<E>()).map_or(0, Vec::len)
    }

    pub fn is_empty(&self) -> bool {
        self.routes.is_empty()
    }

    fn add<M: Module + Handles<E>, E: Event>(
        &mut self,
        module: usize,
        priority: Priority,
        activity: Activity,
    ) {
        // A non-capturing closure, so this coerces to a plain function
        // pointer: one instantiation per (module, event) pair, resolved at
        // compile time rather than stored per route.
        let invoke: Invoke = |module, event, cx| {
            let module = module
                .as_any_mut()
                .downcast_mut::<M>()
                .expect("a route always points at the module that registered it");
            let event = event
                .downcast_mut::<E>()
                .expect("a route is only ever invoked for the type it is keyed by");

            module.handle(event, cx);
        };

        let routes = self.routes.entry(TypeId::of::<E>()).or_default();
        routes.push(Route { module, priority, activity, invoke });

        // Kept sorted so dispatch is a straight walk. Registration happens
        // once at startup; dispatch happens every frame.
        routes.sort_by_key(|route| route.priority);
    }

    /// Walks the routes for `event`, calling `run` for each one that applies.
    ///
    /// The registry supplies `run` because it, not the dispatcher, owns the
    /// modules — which is what keeps the two borrows disjoint.
    pub(crate) fn each_route<E: Event>(
        &self,
        mut run: impl FnMut(usize, Activity, Invoke) -> bool,
    ) {
        let Some(routes) = self.routes.get(&TypeId::of::<E>()) else {
            return;
        };

        for route in routes {
            if !run(route.module, route.activity, route.invoke) {
                break;
            }
        }
    }
}

impl core::fmt::Debug for Dispatcher {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let total: usize = self.routes.values().map(Vec::len).sum();
        formatter
            .debug_struct("Dispatcher")
            .field("event_types", &self.routes.len())
            .field("routes", &total)
            .finish()
    }
}

/// The handle a module uses to declare what it listens to.
///
/// Handed to [`Module::subscribe`] at registration. The `M` parameter is what
/// makes `on::<E>()` require that `M` really does handle `E`.
pub struct Subscriptions<'a, M> {
    dispatcher: &'a mut Dispatcher,
    module: usize,
    marker: PhantomData<fn() -> M>,
}

impl<'a, M: Module> Subscriptions<'a, M> {
    pub(crate) fn new(dispatcher: &'a mut Dispatcher, module: usize) -> Self {
        Self { dispatcher, module, marker: PhantomData }
    }

    /// Handles `E` while the module is switched on.
    pub fn on<E: Event>(&mut self)
    where
        M: Handles<E>,
    {
        self.with::<E>(Priority::NORMAL, Activity::WhenEnabled);
    }

    /// Handles `E` at a chosen point in the order.
    pub fn on_at<E: Event>(&mut self, priority: Priority)
    where
        M: Handles<E>,
    {
        self.with::<E>(priority, Activity::WhenEnabled);
    }

    /// Handles `E` even while the module is switched off.
    pub fn always<E: Event>(&mut self)
    where
        M: Handles<E>,
    {
        self.with::<E>(Priority::NORMAL, Activity::Always);
    }

    /// The general form the others delegate to.
    pub fn with<E: Event>(&mut self, priority: Priority, activity: Activity)
    where
        M: Handles<E>,
    {
        self.dispatcher.add::<M, E>(self.module, priority, activity);
    }
}

impl<M> core::fmt::Debug for Subscriptions<'_, M> {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter.debug_struct("Subscriptions").field("module", &self.module).finish()
    }
}
