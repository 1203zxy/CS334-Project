.bail on
PRAGMA journal_mode=DELETE;
PRAGMA synchronous=FULL;
PRAGMA synchronous;
SELECT count(*),sum(id),min(body),max(body) FROM sample;
PRAGMA integrity_check;
