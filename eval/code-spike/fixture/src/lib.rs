pub mod text;
pub fn add(a: i32, b: i32) -> i32 { a + b }
pub fn max_of(a: i32, b: i32) -> i32 { if a < b { a } else { b } }
#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn max_works() { assert_eq!(max_of(2, 7), 7); }
}
