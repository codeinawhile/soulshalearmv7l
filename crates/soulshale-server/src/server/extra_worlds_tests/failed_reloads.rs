//! Reloads of data packs that fail: the packs loaded last stay selected, also in `level.dat`,
//! and their files stay readable.

use soulshale_storage::level_dat::LevelData;

use super::*;

const META: &str = r#"{"pack": {"description": "T", "min_format": 100, "max_format": 9999}}"#;
/// An advancement that does not load.
const BROKEN: (&str, &[u8]) = ("data/trial/advancement/broken.json", b"{");

/// A server that loads its reloads on threads of their own, as outside of tests.
fn start_reloading(dir: &Path) -> Server {
    write_config(dir, "");
    start_with(dir, false, |_| {}).expect("server starts")
}

fn write_zip(file: &Path, files: &[(&str, &[u8])]) {
    let mut zip = zip::ZipWriter::new(fs::File::create(file).unwrap());
    let options = zip::write::SimpleFileOptions::default();
    for (path, bytes) in [("pack.mcmeta", META.as_bytes())].iter().chain(files) {
        zip.start_file(*path, options).unwrap();
        zip.write_all(bytes).unwrap();
    }
    zip.finish().unwrap();
}

fn write_folder(pack: &Path, files: &[(&str, &[u8])]) {
    for (path, bytes) in [("pack.mcmeta", META.as_bytes())].iter().chain(files) {
        let file = pack.join(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, bytes).unwrap();
    }
}

/// Waits until every reload started so far has ended.
fn finish_reloads(server: &mut Server) {
    let (ended, end) = std::sync::mpsc::channel();
    let packs = &server.global.systems.packs;
    packs.spawn(move || ended.send(()).unwrap()).unwrap();
    end.recv_timeout(WAIT).expect("the reloads end");
    server.step_once();
}

fn selected(server: &Server) -> Vec<String> {
    let packs = server.global.systems.packs.repository();
    packs.selected().to_vec()
}

#[test]
fn overlapping_failed_reloads_restore_the_packs_loaded_last() {
    let dir = new_dir("overlapping-reloads");
    let packs = dir.join("world/datapacks");
    write_folder(&packs.join("old"), &[]);
    let mut server = start_reloading(&dir);
    let level = |server: &Server| server.global.world.level.data_pack_config().unwrap();
    let at_start = level(&server);

    write_folder(&packs.join("broken"), &[BROKEN]);
    // Neither loads before both are started.
    let global = Arc::clone(&server.global);
    let hold = global.systems.packs.serial();
    server.run_console_command("reload");
    write_folder(&packs.join("good"), &[]);
    server.run_console_command("reload");
    assert_eq!(selected(&server).len(), 3, "both new packs are selected");
    drop(hold);
    finish_reloads(&mut server);
    assert_eq!(global.systems.packs.applied(), 0);
    assert_eq!(selected(&server), ["file/old"]);
    assert_eq!(level(&server), at_start);

    // A reload that loads is what the failed one after it falls back to, before it is applied.
    fs::remove_dir_all(packs.join("broken")).unwrap();
    let hold = global.systems.packs.serial();
    server.run_console_command("reload");
    let loaded = level(&server);
    write_folder(&packs.join("broken"), &[BROKEN]);
    server.run_console_command("reload");
    drop(hold);
    finish_reloads(&mut server);
    assert_eq!(global.systems.packs.applied(), 1);
    assert_eq!(selected(&server), ["file/old", "file/good"]);
    assert_eq!(level(&server), loaded);

    server.shutdown();
    drop(global);
    let saved = LevelData::read(&dir.join("world")).unwrap().unwrap();
    assert_eq!(saved.data_packs(), Some((loaded.enabled, loaded.disabled)));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn a_changed_zip_pack_stays_readable_when_its_reload_fails() {
    let dir = new_dir("changed-zip-pack");
    let packs = dir.join("world/datapacks");
    fs::create_dir_all(&packs).unwrap();
    let file = packs.join("trial.zip");
    let template = dir.join("template.nbt");
    soulshale_storage::files::write_gzip_nbt(&template, &soulshale_nbt::Compound::new(), false)
        .unwrap();
    let template = fs::read(template).unwrap();
    let house = ("data/trial/structure/house.nbt", &template[..]);
    write_zip(&file, &[house]);
    let mut server = start_reloading(&dir);
    let extracted = || -> Vec<String> {
        let read = fs::read_dir(dir.join("cache/datapacks")).unwrap();
        read.map(|e| e.unwrap())
            .filter(|e| e.file_type().unwrap().is_dir())
            .map(|e| e.file_name().into_string().unwrap())
            .collect()
    };
    // Without the Vanilla pack structures are read from the packs since the first reload.
    server.run_console_command("reload");
    finish_reloads(&mut server);
    let in_use = extracted();
    assert_eq!(in_use.len(), 1);

    for size in 1..3 {
        let filler = vec![b' '; size * 100];
        write_zip(&file, &[BROKEN, ("filler", &filler)]);
        server.run_console_command("reload");
        finish_reloads(&mut server);
        assert_eq!(server.global.systems.packs.applied(), 1);
        assert_eq!(extracted(), in_use, "only the folder in use is left");
    }
    let templates = Arc::clone(&server.global.world.templates);
    assert!(templates.get("trial:house").unwrap().is_some());

    write_zip(&file, &[("data/trial/structure/tower.nbt", &template[..])]);
    server.run_console_command("reload");
    finish_reloads(&mut server);
    assert_eq!(server.global.systems.packs.applied(), 2);
    assert!(templates.get("trial:house").unwrap().is_none());
    assert!(templates.get("trial:tower").unwrap().is_some());
    server.run_console_command("reload");
    finish_reloads(&mut server);
    let now = extracted();
    assert_eq!(now.len(), 1, "the replaced folder is gone: {now:?}");
    assert_ne!(now, in_use);

    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}
