//! Home room stub (filled by Order 04).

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
    super::draw_stub(c, s, Room::Home);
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

pub fn submit(s: &mut DeskState, text: String) -> Vec<msg::Fx> {
    let who = s.who.clone();
    super::start_message(s, &who, text)
}

pub fn apply(_s: &mut DeskState, m: Msg) -> Vec<msg::Fx> {
    match m {}
}

pub fn ask(_s: &DeskState) -> Option<String> {
    None
}

pub fn reveal(_s: &mut DeskState, _id: &str) {}

pub fn can_type(_s: &DeskState) -> bool {
    true
}

pub fn place(_s: &DeskState) -> String {
    "home".to_owned()
}

pub async fn run(fx: Fx, _ctx: Ctx) {
    match fx {}
}
