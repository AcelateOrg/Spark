//! No script debugger in a browser: a page cannot block in the middle of a script.

use std::rc::Rc;

use mlua::{FromLuaMulti, Function, IntoLuaMulti, Lua, Thread};

use crate::convert::LuaResult;

pub(crate) enum Debugger {}

impl Debugger {
    pub(crate) fn attached(&self) -> bool {
        match *self {}
    }
    pub(crate) fn pump(&self, _lua: Option<&Lua>) {
        match *self {}
    }
    pub(crate) fn wait_for_client(&self) {
        match *self {}
    }
    pub(crate) fn forget(&self) {
        match *self {}
    }
}

pub(crate) fn call<R: FromLuaMulti>(_lua: &Lua, f: &Function, args: impl IntoLuaMulti) -> LuaResult<R> {
    f.call(args)
}
pub(crate) fn task_failed(_lua: &Lua, _thread: &Thread, _error: &mlua::Error) {}
pub(crate) fn poll(_lua: &Lua) {}
pub(crate) fn loaded(_lua: &Lua, _file: &str, _main: &Function) {}
pub(crate) fn compiler(_lua: &Lua, compiler: mlua::chunk::Compiler) -> mlua::chunk::Compiler {
    compiler
}
pub(crate) fn install(_lua: &Lua, _debugger: Option<&Rc<Debugger>>) -> LuaResult<()> {
    Ok(())
}
/// What a debugger holds while scripts run.
pub(crate) struct Entered;

pub(crate) fn enter(_lua: &Lua, _debugger: Option<&Rc<Debugger>>) -> Option<Entered> {
    None
}
