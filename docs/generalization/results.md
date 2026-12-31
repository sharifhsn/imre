# Paired generalization results

Each post-change execution matched CPython exit status, stdout, stderr and file hashes. Before and after used O0, O3 and O0 with AddressSanitizer. The post-change run also executed O3 with all definitions for every full check that succeeded. Counts below are programs. Gained counts programs that previously did not compile.

| Family | Cases | Matched before | Wrong before | Matched after | Full after | Reachable only | Gained | Counterexamples refused | Known gaps |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| callback | 3 | 2 | 0 | 2 | 2 | 0 | 0 | 1 | 0 |
| cycles | 4 | 3 | 0 | 3 | 3 | 0 | 0 | 1 | 0 |
| dataclass | 16 | 2 | 0 | 2 | 2 | 0 | 0 | 14 | 0 |
| exception | 14 | 2 | 0 | 8 | 8 | 0 | 6 | 6 | 0 |
| holdout body | 5 | 3 | 0 | 3 | 3 | 0 | 0 | 0 | 2 |
| holdout package | 8 | 3 | 0 | 3 | 0 | 3 | 0 | 0 | 5 |
| initialization | 5 | 3 | 0 | 3 | 3 | 0 | 0 | 1 | 1 |
| local import | 12 | 7 | 0 | 7 | 7 | 0 | 0 | 5 | 0 |
| paths | 2 | 2 | 0 | 2 | 2 | 0 | 0 | 0 | 0 |
| reachability | 18 | 4 | 0 | 4 | 1 | 3 | 0 | 11 | 3 |
| reader | 29 | 12 | 16 | 18 | 18 | 0 | 1 | 0 | 11 |
| receiver | 3 | 0 | 0 | 2 | 2 | 0 | 2 | 1 | 0 |
| regex | 13 | 2 | 0 | 6 | 6 | 0 | 4 | 7 | 0 |
| stream | 12 | 2 | 0 | 5 | 5 | 0 | 3 | 5 | 2 |
| tuple generator | 22 | 10 | 6 | 12 | 12 | 0 | 2 | 1 | 9 |
| union | 9 | 3 | 0 | 3 | 3 | 0 | 0 | 5 | 1 |
| weak | 8 | 4 | 0 | 4 | 4 | 0 | 0 | 0 | 4 |
| Total | 183 | 64 | 22 | 87 | 81 | 6 | 18 | 58 | 38 |

The previous run had 80 full-check successes and 22 programs with differing output in at least one native mode.
The post-change run includes 342 matching native executions.

Counterexamples are valid Python with behavior outside the guarded lowering. A refusal may come from an earlier check. Known gaps cover intended uses that still fail to compile. Both categories have zero post-change native runs.

## Corrected wrong output

`alias_owner`, `exact_local`, `live_owner`, `local_property`, `rebound_method`.

## Wrong output now refused

`branch_owners`, `crossed_args`, `crossed_frame`, `ctor_diff_twice`, `ctor_iterable`, `ctor_keyword`, `ctor_length`, `ctor_saved`, `ctor_twice`, `erased_missing`, `erased_relay`, `erased_source`, `indirect_observer`, `reader_bytes_alias`, `reader_bytes_path`, `reader_descriptor`, `stored_or_plain`.

## New native matches

`base_target`, `class_explicit`, `class_renamed`, `ctor_cross_single`, `ctor_renamed`, `fixed_edges`, `literal_backslash`, `positional_lookup`, `positional_methods`, `renamed_bound`, `renamed_local`, `renamed_lookup`, `slot_positional_only`, `slot_receiver`, `slot_renamed`, `slot_required`, `word_boundary`, `word_escaped_escape`.

## Reachable only

`broken_ini`, `comments_package`, `decorator`, `dormant`, `parse_ini`, `relocated_markers`.

## Known gaps

`abbreviate_package`, `alias_read`, `aliases`, `branch_owners`, `captured_cell`, `class_doc`, `closed_alias`, `config_api`, `crossed_args`, `crossed_frame`, `ctor_cross_twice`, `ctor_diff_twice`, `ctor_iterable`, `ctor_keyword`, `ctor_length`, `ctor_reused`, `ctor_saved`, `ctor_twice`, `detach`, `erased_missing`, `erased_relay`, `erased_source`, `first_n_package`, `indirect_observer`, `inferred_stream`, `initialized_detach`, `last_alias`, `marker_docstring`, `observed_factory`, `reader_bytes_alias`, `reader_bytes_path`, `reader_descriptor`, `recipes_body`, `recipes_package`, `stored_or_plain`, `strip_body`, `strip_package`, `strong_value`.
