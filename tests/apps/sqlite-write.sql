.bail on
PRAGMA journal_mode=DELETE;
PRAGMA synchronous=FULL;
PRAGMA synchronous;
CREATE TABLE sample(id INTEGER PRIMARY KEY, body TEXT NOT NULL);
BEGIN IMMEDIATE;
WITH RECURSIVE seq(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM seq WHERE i<1024)
INSERT INTO sample SELECT i, printf('item-%04d', i) FROM seq;
COMMIT;
BEGIN IMMEDIATE;
DELETE FROM sample WHERE id=1;
INSERT INTO sample VALUES (2048, 'discard');
ROLLBACK;
SELECT count(*),sum(id),min(body),max(body) FROM sample;
PRAGMA integrity_check;
