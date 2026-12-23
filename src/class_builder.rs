//! Defines a shell class together with the help of its methods.

use rquickjs::{function::IntoJsFunc, object::Property, Ctx, Function, Object, Result};

use crate::{
    classes::ShellClass,
    help::{self, ClassHelp},
    js::ShellSymbol,
};

pub(crate) struct ClassBuilder<'js> {
    class: ShellClass,
    parent: Option<Object<'js>>,
    pub(crate) proto: Object<'js>,
    help: ClassHelp,
}

impl<'js> ClassBuilder<'js> {
    pub(crate) fn new(ctx: &Ctx<'js>, class: ShellClass, title: &'static str) -> Result<Self> {
        let help =
            ClassHelp { title, prefix: class.name(), docs: None, methods: Vec::new(), inspect_as_printable: true };
        Ok(ClassBuilder { class, parent: None, proto: Object::new(ctx.clone())?, help })
    }

    pub(crate) fn extending(
        ctx: &Ctx<'js>,
        class: ShellClass,
        parent: ShellClass,
        title: &'static str,
    ) -> Result<Self> {
        let parent = parent.constructor(ctx).into_inner().into_inner();
        let proto = Object::new_proto(ctx.clone(), Some(&parent.get("prototype")?))?;
        Ok(ClassBuilder { parent: Some(parent), proto, ..Self::new(ctx, class, title)? })
    }

    /// Link to a page of the MongoDB method reference.
    pub(crate) fn manual(self, page: &str) -> Self {
        self.docs(format!("{}/{page}", help::MANUAL))
    }

    pub(crate) fn docs(mut self, address: impl Into<String>) -> Self {
        self.help.docs = Some(address.into());
        self
    }

    /// Name the methods after a global instead of the class.
    pub(crate) fn prefix(mut self, prefix: &'static str) -> Self {
        self.help.prefix = prefix;
        self
    }

    /// Print instances like any other object.
    pub(crate) fn plain(mut self) -> Self {
        self.help.inspect_as_printable = false;
        self
    }

    /// Set what the shell prints for an instance.
    pub(crate) fn printable<A, F>(&self, function: F) -> Result<()>
    where
        F: IntoJsFunc<'js, A> + 'js,
    {
        let ctx = self.proto.ctx();
        let function = Function::new(ctx.clone(), function)?;
        self.proto.prop(ShellSymbol::Printable.get(ctx), Property::from(function).writable().configurable())
    }

    /// Describe a method. The help lists methods in the order they are described.
    /// A second description of a method replaces the first.
    pub(crate) fn describe(&mut self, method: &'static str, description: &'static str) {
        match self.help.methods.iter_mut().find(|(name, _)| *name == method) {
            Some(entry) => entry.1 = description,
            None => self.help.methods.push((method, description)),
        }
    }

    pub(crate) fn describe_all(&mut self, methods: &[(&'static str, &'static str)]) {
        for (method, description) in methods {
            self.describe(method, description);
        }
    }

    /// List the methods by name in the help.
    pub(crate) fn sort_help(&mut self) {
        self.help.methods.sort_unstable();
    }

    /// Make a method available under a second name.
    pub(crate) fn alias(&mut self, name: &'static str, method: &str, description: &'static str) -> Result<()> {
        self.proto.set(name, self.proto.get::<_, Function>(method)?)?;
        self.describe(name, description);
        Ok(())
    }

    /// Create the constructor and make it available to the rest of the shell.
    pub(crate) fn finish<A, F>(self, length: usize, constructor: F) -> Result<Function<'js>>
    where
        F: IntoJsFunc<'js, A> + 'js,
    {
        let ctx = self.proto.ctx().clone();
        let constructor = crate::js::constructor(self.proto.clone(), self.class.name(), length, constructor)?;
        if let Some(parent) = &self.parent {
            constructor.set_prototype(Some(parent))?;
        }
        help::describe_class(&self.proto, self.class, self.help)?;
        self.class.define(&ctx, constructor.clone())?;
        Ok(constructor)
    }
}
