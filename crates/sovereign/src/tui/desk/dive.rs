//! Dive panel stub (filled by Order 05).

use super::canvas::Canvas;
use super::msg::{self, Key};
use super::net::Ctx;
use super::state::DeskState;

#[derive(Debug, Clone, Default)]
pub struct State;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Act {}

#[derive(Debug, Clone)]
pub enum Fx {}

#[derive(Debug, Clone)]
pub enum Msg {}

impl State {
    pub fn is_open(&self) -> bool {
        false
    }

    pub fn has_countdown(&self) -> bool {
        false
    }
}

pub fn draw(_c: &mut Canvas<msg::Act>, _s: &mut DeskState) {}

pub fn enter(_s: &mut DeskState) -> Vec<msg::Fx> {
    Vec::new()
}

pub fn poll(_s: &mut DeskState) -> Vec<msg::Fx> {
    Vec::new()
}

pub fn key(_s: &mut DeskState, _k: &Key) -> Option<Vec<msg::Fx>> {
    None
}

pub fn act(_s: &mut DeskState, a: Act) -> Vec<msg::Fx> {
    match a {}
}

pub fn wheel(_s: &mut DeskState, _d: i32) -> Vec<msg::Fx> {
    Vec::new()
}

pub fn submit(_s: &mut DeskState, _text: String) -> Vec<msg::Fx> {
    Vec::new()
}

pub fn apply(_s: &mut DeskState, m: Msg) -> Vec<msg::Fx> {
    match m {}
}

pub fn ask(_s: &DeskState) -> Option<String> {
    None
}

pub fn reveal(_s: &mut DeskState, _id: &str) {}

pub async fn run(fx: Fx, _ctx: Ctx) {
    match fx {}
}
