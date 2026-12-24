use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::{Duration, Instant},
};

use rquickjs::{
    class::{Trace, Tracer},
    Object, Result, Value,
};

use super::{namespace, reveal, Database, Handle, Session, State};
use crate::{
    classes::ShellClass,
    encryption::Encryption,
    errors::{self, ErrorClass},
    native::{ClientId, ConnectionInfo},
};

/// A connection string, and how to show it without its password.
pub(crate) struct Address {
    pub(crate) uri: String,
    pub(crate) redacted: String,
}

pub(crate) struct MongoState<'js> {
    address: RefCell<Address>,
    client: Cell<ClientId>,
    closed: Cell<bool>,
    default_database: String,
    hosts: Vec<String>,
    server_api: Value<'js>,
    encryption: Option<Rc<Encryption<'js>>>,
    databases: Object<'js>,
    sessions: RefCell<Vec<Session<'js>>>,
    read_preference: RefCell<Option<Object<'js>>>,
    read_concern: RefCell<Option<Object<'js>>>,
    write_concern: RefCell<Option<Object<'js>>>,
    /// The last reply to `hello` and when it came in.
    hello: RefCell<Option<(Instant, Object<'js>)>>,
}

crate::js::native_class!(MongoState as "Mongo", Readable);

impl<'js> Trace<'js> for MongoState<'js> {
    fn trace<'a>(&self, tracer: Tracer<'a, 'js>) {
        self.server_api.trace(tracer);
        if let Some(encryption) = &self.encryption {
            encryption.trace(tracer);
        }
        self.databases.trace(tracer);
        self.sessions.borrow().trace(tracer);
        self.read_preference.borrow().trace(tracer);
        self.read_concern.borrow().trace(tracer);
        self.write_concern.borrow().trace(tracer);
        if let Some((_, reply)) = &*self.hello.borrow() {
            reply.trace(tracer);
        }
    }
}

impl<'js> State<'js> for MongoState<'js> {}

/// A connection to a deployment.
pub(crate) type Mongo<'js> = Handle<'js, MongoState<'js>>;

impl<'js> Mongo<'js> {
    pub(crate) fn new(
        prototype: &Object<'js>,
        address: Address,
        server_api: Value<'js>,
        encryption: Option<Encryption<'js>>,
        connection: &ConnectionInfo<'js>,
    ) -> Result<Self> {
        let default_database = connection.default_database.as_deref().filter(|name| !name.is_empty());
        let state = MongoState {
            address: RefCell::new(address),
            client: Cell::new(connection.client.id()),
            closed: Cell::new(false),
            default_database: default_database.unwrap_or("test").to_owned(),
            hosts: connection.hosts.clone(),
            server_api,
            encryption: encryption.map(Rc::new),
            databases: Object::new_proto(prototype.ctx().clone(), None)?,
            sessions: RefCell::default(),
            read_preference: RefCell::default(),
            read_concern: RefCell::default(),
            write_concern: RefCell::new(connection.write_concern.clone()),
            hello: RefCell::default(),
        };
        Self::create(prototype, state)
    }

    pub(crate) fn uri(&self) -> String {
        self.state.borrow().address.borrow().uri.clone()
    }

    pub(crate) fn redacted_uri(&self) -> String {
        self.state.borrow().address.borrow().redacted.clone()
    }

    pub(crate) fn client(&self) -> ClientId {
        self.state.borrow().client.get()
    }

    pub(crate) fn server_api(&self) -> Value<'js> {
        self.state.borrow().server_api.clone()
    }

    /// The options for client-side field level encryption, if the connection has them.
    pub(crate) fn encryption(&self) -> Option<Rc<Encryption<'js>>> {
        self.state.borrow().encryption.clone()
    }

    /// Continue with another client, for example after a change of credentials.
    pub(crate) fn replace_client(&self, address: Address, client: ClientId) {
        let state = self.state.borrow();
        state.address.replace(address);
        state.client.set(client);
        state.hello.take();
    }

    pub(crate) fn closed(&self) -> bool {
        self.state.borrow().closed.get()
    }

    pub(crate) fn set_closed(&self) {
        self.state.borrow().closed.set(true);
    }

    pub(crate) fn assert_open(&self) -> Result<()> {
        if self.closed() {
            return Err(errors::thrown(
                self.ctx(),
                ErrorClass::MongoNotConnectedError,
                "Client must be connected before running operations",
            ));
        }
        Ok(())
    }

    fn databases(&self) -> Object<'js> {
        self.state.borrow().databases.clone()
    }

    /// The database with this name. Every lookup returns the same object.
    pub(crate) fn database(&self, name: &str) -> Result<Database<'js>> {
        namespace::cached_database(&self.databases(), name, self, None)
    }

    pub(super) fn new_database(&self, name: &str, session: Option<&Session<'js>>) -> Result<Database<'js>> {
        let prototype = ShellClass::Database.prototype(self.ctx())?;
        Database::new(&prototype, self.clone(), name.to_owned(), session.cloned())
    }

    pub(crate) fn default_database(&self) -> Result<Database<'js>> {
        self.database(&self.default_database_name())
    }

    fn default_database_name(&self) -> String {
        self.state.borrow().default_database.clone()
    }

    /// The sessions that have not ended.
    pub(crate) fn sessions(&self) -> Vec<Session<'js>> {
        self.state.borrow().sessions.borrow().clone()
    }

    pub(super) fn add_session(&self, session: Session<'js>) {
        self.state.borrow().sessions.borrow_mut().push(session);
    }

    pub(super) fn remove_session(&self, session: &Session<'js>) {
        let state = self.state.borrow();
        let index = state.sessions.borrow().iter().position(|entry| entry == session);
        // Dropping the session can run finalizers, so release the list first.
        let removed = index.map(|index| state.sessions.borrow_mut().remove(index));
        drop(removed);
    }

    pub(crate) fn read_preference(&self) -> Option<Object<'js>> {
        self.state.borrow().read_preference.borrow().clone()
    }

    pub(crate) fn set_read_preference(&self, preference: Option<Object<'js>>) {
        self.state.borrow().read_preference.replace(preference);
    }

    pub(crate) fn read_concern(&self) -> Option<Object<'js>> {
        self.state.borrow().read_concern.borrow().clone()
    }

    pub(crate) fn set_read_concern(&self, concern: Option<Object<'js>>) {
        self.state.borrow().read_concern.replace(concern);
    }

    pub(crate) fn write_concern(&self) -> Option<Object<'js>> {
        self.state.borrow().write_concern.borrow().clone()
    }

    pub(crate) fn set_write_concern(&self, concern: Option<Object<'js>>) {
        self.state.borrow().write_concern.replace(concern);
    }

    /// The last reply to `hello`, unless it is older than this.
    pub(crate) fn recent_hello(&self, max_age: Duration) -> Option<Object<'js>> {
        let state = self.state.borrow();
        let hello = state.hello.borrow();
        hello.as_ref().filter(|(at, _)| at.elapsed() <= max_age).map(|(_, reply)| reply.clone())
    }

    pub(crate) fn remember_hello(&self, reply: Object<'js>) {
        self.state.borrow().hello.replace(Some((Instant::now(), reply)));
    }

    pub(crate) fn reveal(prototype: &Object<'js>) -> Result<()> {
        reveal(prototype, "_uri", Self::uri)?;
        reveal(prototype, "_redactedUri", Self::redacted_uri)?;
        reveal(prototype, "_clientId", Self::client)?;
        reveal(prototype, "_closed", Self::closed)?;
        reveal(prototype, "_defaultDatabase", Self::default_database_name)?;
        reveal(prototype, "_hosts", |mongo: &Self| mongo.state.borrow().hosts.clone())?;
        reveal(prototype, "_serverApi", Self::server_api)?;
        reveal(prototype, "_databases", Self::databases)?;
        reveal(prototype, "_sessions", Self::sessions)?;
        reveal(prototype, "_readPref", Self::read_preference)?;
        reveal(prototype, "_readConcern", Self::read_concern)?;
        reveal(prototype, "_writeConcern", Self::write_concern)
    }

    /// A connection to nothing, for tests that never reach the driver.
    #[cfg(test)]
    pub(crate) fn sample(ctx: &rquickjs::Ctx<'js>) -> Result<Self> {
        let address = Address { uri: "mongodb://localhost/".to_owned(), redacted: "mongodb://localhost/".to_owned() };
        let connection = ConnectionInfo::unregistered();
        Self::new(&ShellClass::Mongo.prototype(ctx)?, address, Value::new_undefined(ctx.clone()), None, &connection)
    }
}
