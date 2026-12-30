use std::path::Path;
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let parser = boon::Parser::from_file(Path::new(&a[1])).unwrap();
    let names = boon::CatalogNames::load(None).unwrap();
    let ctx = parser.parse_to_tick(a[2].parse().unwrap()).unwrap();
    let ser = ctx.serializers().get("CCitadelPlayerController").unwrap();
    for (slot, e) in ctx.entities().iter() {
        if e.class_name.as_ref() != "CCitadelPlayerController" { continue; }
        let hero = names.hero_name(e.get_i64(ser.resolve_field_key("m_PlayerDataGlobal.m_nHeroID")));
        let n = e.get_i64(ser.resolve_field_key("m_PlayerDataGlobal.m_vecUpgrades"));
        let items: Vec<String> = (0..n).map(|i| { let id = e.get_u32(ser.resolve_field_key(&format!("m_PlayerDataGlobal.m_vecUpgrades.{i}"))); let nm = names.ability_name(id); names.ability_display_name(nm).unwrap_or(nm).to_string() }).collect();
        println!("{slot} {hero} ({n}): {}", items.join(", "));
    }
}
