create table name (id integer primary key, kind int, print blob unique, text blob, withdrawn int not null default 0) strict;
create table name_set (id integer primary key, print blob unique) strict;
create table entry (name_set int, role int, name int) strict;
create index entry_set on entry (name_set);
create index entry_name on entry (name);
create table detail (id integer primary key, print blob unique, version int, bytes blob) strict;
create table work (print blob primary key, name int, scope blob) strict;
create table scope (print blob primary key, last_red int not null default 0) strict;
create table attempt (started integer primary key, work blob, scope blob, run int, open int) strict;
create index attempt_scope on attempt (scope) where open;
create table outcome (
    seq integer primary key, work blob, started int, proof blob, asked blob, reads int, found int,
    complete int, state int, run int, at int, tied blob, snapshot int
) strict;
create index outcome_work on outcome (work);
create table made (outcome int, place int, name int, content blob) strict;
create index made_outcome on made (outcome);
create table has_detail (outcome int, place int, role int, detail int) strict;
create index has_detail_outcome on has_detail (outcome);
create table link (name int, way text, to_id int, unique (name, way, to_id)) strict;
create index link_to on link (way, to_id);
create table snapshot (id integer primary key, parent int) strict;
create table snapshot_file (snapshot int, name int, content blob, primary key (snapshot, name)) strict;
create table worktree (path blob primary key, snapshot int) strict;
create table used (path blob, name int, work blob, primary key (path, name)) strict;
create table counter (seq int not null) strict;
insert into counter values (0);
create view hangs (upper, lower) as
    select l.name, e.name from link l join entry e on e.name_set = l.to_id where l.way = 'read'
    union all select e.name, l.name from link l join entry e on e.name_set = l.to_id where l.way = 'found'
    union all select l.to_id, l.name from link l where l.way = 'made';
