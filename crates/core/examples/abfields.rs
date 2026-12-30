use std::path::Path;
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let parser = boon::Parser::from_file(Path::new(&a[1])).unwrap();
    let names = boon::CatalogNames::load(None).unwrap();
    for tick in [6000, 60000] {
        let ctx = parser.parse_to_tick(tick).unwrap();
        for (_, e) in ctx.entities().iter() {
            let Some(ser) = ctx.serializers().get(&e.class_name) else { continue };
            let id = e.get_u32(ser.resolve_field_key("m_nSubclassID"));
            let n = names.ability_name(id);
            if n != a[2] { continue; }
            println!("== tick {tick} class={} {}", e.class_name, n);
            let mut rows: Vec<(String, String)> = e.fields.iter().map(|(k, v)| (ser.field_name_for_key(*k).unwrap_or_default(), format!("{v:?}"))).collect();
            rows.sort();
            for (k, v) in rows { if !k.starts_with("m_vec") && !k.contains("Body") { println!("  {k} = {}", v.chars().take(60).collect::<String>()); } }
        }
    }
}
