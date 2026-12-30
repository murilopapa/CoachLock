//! Track hero abilities and active items: casts, cooldowns and readiness.

use std::collections::HashMap;
use std::sync::Arc;

use boon::{Context, EntityChangeKind, EntityId, SerializerContainer};

use crate::model::AbilityKind;

/// `m_eAbilitySlot` of the four signature abilities; the last is the ultimate.
pub const SIGNATURE_SLOTS: [i32; 4] = [0, 2, 4, 6];
pub const ULT_SLOT: i32 = 6;

const FIELDS: [&str; 7] = [
    "m_nSubclassID",
    "m_eAbilitySlot",
    "m_flCastCompletedTime",
    "m_flCooldownEnd",
    "m_iRemainingCharges",
    "m_hOwnerEntity",
    "m_nUpgradeInfo",
];

type Keys = [Option<u64>; FIELDS.len()];

/// Entity classes that carry ability cooldown state (abilities and items).
pub fn ability_classes(serializers: &SerializerContainer) -> Vec<String> {
    serializers
        .iter()
        .filter(|(_, s)| {
            ["m_flCooldownEnd", "m_hOwnerEntity", "m_nSubclassID", "m_eAbilitySlot"]
                .iter()
                .all(|f| s.resolve_field_key(f).is_some())
        })
        .map(|(name, _)| name.to_string())
        .collect()
}

struct Tracked {
    player: i32,
    ability_id: u32,
    kind: AbilityKind,
    last_cast: f32,
    cooldown_end: f32,
    charges: i32,
    learned: bool,
    /// Seen with charges, so readiness depends on the charge count.
    charged: bool,
    casts: u32,
}

impl Tracked {
    fn ready(&self, now: f32) -> bool {
        if self.charged {
            self.charges > 0 || self.cooldown_end <= now
        } else {
            self.cooldown_end <= now
        }
    }

    /// Learned signature abilities; items only once they proved to be actives.
    fn usable(&self) -> bool {
        match self.kind {
            AbilityKind::Item => self.casts > 0,
            _ => self.learned,
        }
    }
}

#[derive(Default)]
pub struct AbilityTracker {
    keys: HashMap<Arc<str>, Option<Keys>>,
    tracked: HashMap<EntityId, Tracked>,
}

impl AbilityTracker {
    /// Process this tick's entity updates.
    ///
    /// `owner_slot` maps an owner pawn handle to its player slot. `classify`
    /// returns `None` for abilities to ignore (movement, melee, weapons).
    /// `on_cast` receives each new cast completion.
    pub fn update(
        &mut self,
        ctx: &Context,
        owner_slot: impl Fn(u32) -> Option<i32>,
        classify: impl Fn(u32, i32) -> Option<AbilityKind>,
        mut on_cast: impl FnMut(i32, u32, AbilityKind),
    ) {
        let entities = ctx.entities();
        for change in entities.entity_changes() {
            if matches!(change.kind, EntityChangeKind::Deleted) {
                self.tracked.remove(&change.id());
            }
        }
        for &index in entities.updated_indices() {
            let Some(entity) = entities.get(index) else {
                continue;
            };
            let keys = *self
                .keys
                .entry(Arc::clone(&entity.class_name))
                .or_insert_with(|| {
                    let s = ctx.serializers().get(&entity.class_name)?;
                    let keys = FIELDS.map(|f| s.resolve_field_key(f));
                    keys[3].is_some().then_some(keys)
                });
            let Some([id, slot, cast, cd_end, charges, owner, upgrade]) = keys else {
                continue;
            };
            let ability_id = entity.get_u32(id);
            let ability_slot = entity.get_i64(slot) as i32;
            let Some(player) = entity.get_handle(owner).and_then(&owner_slot) else {
                continue;
            };
            let Some(kind) = classify(ability_id, ability_slot) else {
                continue;
            };
            let cast_time = entity.get_f32(cast);
            let charge_count = entity.get_i64(charges) as i32;
            let state = self.tracked.entry(entity.id()).or_insert(Tracked {
                player,
                ability_id,
                kind,
                // The first observation can already hold a past cast.
                last_cast: cast_time,
                cooldown_end: 0.0,
                charges: 0,
                learned: false,
                charged: false,
                casts: 0,
            });
            if state.player != player || state.ability_id != ability_id {
                *state = Tracked {
                    player,
                    ability_id,
                    kind,
                    last_cast: cast_time,
                    cooldown_end: 0.0,
                    charges: 0,
                    learned: false,
                    charged: false,
                    casts: 0,
                };
            }
            state.cooldown_end = entity.get_f32(cd_end);
            state.charges = charge_count;
            state.charged |= charge_count > 0;
            state.learned = entity.get_i64(upgrade) != 0;
            if cast_time.is_finite() && cast_time > 0.0 && cast_time > state.last_cast {
                state.last_cast = cast_time;
                state.casts += 1;
                on_cast(player, ability_id, kind);
            }
        }
    }

    /// Usable abilities of `player` that were off cooldown at server time `now`.
    pub fn ready(&self, player: i32, now: f32) -> Vec<(u32, AbilityKind)> {
        let mut out: Vec<(u32, AbilityKind)> = self
            .tracked
            .values()
            .filter(|s| s.player == player && s.usable() && s.ready(now))
            .map(|s| (s.ability_id, s.kind))
            .collect();
        out.sort_by_key(|(id, kind)| (*kind, *id));
        out.dedup();
        out
    }

    /// Whether the player's ultimate is learned and ready; `None` if not learned.
    pub fn ult_ready(&self, player: i32, now: f32) -> Option<bool> {
        self.tracked
            .values()
            .find(|s| s.player == player && s.kind == AbilityKind::Ultimate && s.learned)
            .map(|s| s.ready(now))
    }
}
