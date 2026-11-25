//! Эмпирическая проверка AST tree-sitter-rust: дамп S-expr фикстуры.
use tree_sitter::Parser;

fn main() {
    let src = r#"
use crate::health::HealthComponent;
use std::collections::HashMap;

/// A player entity.
pub struct Player {
    pub health: HealthComponent,
    pub name: String,
}

impl Player {
    pub fn new(name: String) -> Self {
        Self { health: HealthComponent::default(), name }
    }

    pub fn take_damage(&mut self, amount: u32) {
        self.health.update_health(amount);
        combat::CombatSystem::resolve_hit(self, amount);
    }
}

pub trait Attackable {
    fn attack(&self, target: &mut Player);
}

pub enum BossState {
    Idle,
    Angry,
}

pub struct Boss;

impl Attackable for Boss {
    fn attack(&self, target: &mut Player) {
        target.take_damage(10);
    }
}

pub fn spawn_player() -> Player {
    Player::new("hero".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_player_death() {
        let mut p = spawn_player();
        p.take_damage(999);
    }
}
"#;
    let mut parser = Parser::new();
    parser
        .set_language(&tree_sitter_rust::LANGUAGE.into())
        .expect("language");
    let tree = parser.parse(src, None).expect("parse");
    println!("{}", tree.root_node().to_sexp());
}
