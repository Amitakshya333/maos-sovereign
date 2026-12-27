//! Library room stub (filled by Order 07).

use super::super::canvas::Canvas;
use super::super::msg::{self, Key, Room};
use super::super::net::Ctx;
use super::super::state::DeskState;

#[derive(Debug, Clone, Default)]
pub struct State;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Act {}

#[derive(Debug, Clone)]
pub enum Fx {}

#[derive(Debug, Clone)]
pub enum Msg {}

pub fn draw(c: &mut Canvas<msg::Act>, s: &mut DeskState) {
    super::draw_stub(c, s, Room::Library);
}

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

pub fn can_type(s: &DeskState) -> bool {
    let narrow = s.size.0 < 84;
    s.tab[Room::Library.idx()] == 0 && (!narrow || s.open)
}

pub fn place(s: &DeskState) -> String {
    let tab = Room::Library
        .tabs()
        .get(s.tab[Room::Library.idx()])
        .copied()
        .unwrap_or("Vault");
    format!("library {tab}")
}

pub async fn run(fx: Fx, _ctx: Ctx) {
    match fx {}
}
