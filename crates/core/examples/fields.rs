use std::path::Path;

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let parser = boon::Parser::from_file(Path::new(&a[1])).unwrap();
    let tick: i32 = a[2].parse().unwrap();
    let class = &a[3];
    let ctx = parser.parse_to_tick(tick).unwrap();
    let ser = ctx.serializers().get(class).unwrap();
    let mut n = 0;
    for (idx, e) in ctx.entities().iter() {
        if e.class_name.as_ref() != class.as_str() { continue; }
        n += 1;
        if n > 1 { continue; }
        println!("== {class} #{idx}");
        let mut rows: Vec<(String, String)> = e.fields.iter()
            .map(|(k, v)| (ser.field_name_for_key(*k).unwrap_or_default(), format!("{v:?}")))
            .collect();
        rows.sort();
        for (k, v) in rows { println!("{k} = {}", v.chars().take(80).collect::<String>()); }
    }
    println!("count={n}");
}
