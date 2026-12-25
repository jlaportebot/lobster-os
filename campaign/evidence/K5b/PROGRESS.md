B1 done: critic::a_refused_umount.., a_file_system_mounted_twice.. (failed before)
M1 M2 applied, gate pending: critic::a_tree_that_revalidates.., removed_directories..
M3 done (035d831, which also holds the M5 tests and model ops)
M4 applied
minor list applied (except prepare_write undo, goes with M6)
M7 written: critic::links_inside_links.., what_is_left_to_walk.. (gate pending)
M6 written: tests/usermem.rs; prepare_write undo (minor) covered (gate pending)
M8 written: semantics tests (gate pending)
