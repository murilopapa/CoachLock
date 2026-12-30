use std::collections::HashSet;
use std::path::Path;
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let parser = boon::Parser::from_file(Path::new(&a[1])).unwrap();
    let filter: HashSet<&str> = ["CCitadelPlayerController"].into_iter().collect();
    let mut next = 0;
    parser.run_to_end_filtered(&filter, |ctx| {
        if ctx.tick() < next { return; }
        next = ctx.tick() + 20000;
        let Some(s) = ctx.serializers().get("CCitadelPlayerController") else { return };
        let k = s.resolve_field_key("m_nTickBase");
        let vals: Vec<i64> = ctx.entities().iter().filter(|(_, e)| e.class_name.as_ref() == "CCitadelPlayerController").map(|(_, e)| e.get_i64(k) - ctx.tick() as i64).collect();
        println!("tick={} tickbase-tick={:?}", ctx.tick(), vals);
    }).unwrap();
}
