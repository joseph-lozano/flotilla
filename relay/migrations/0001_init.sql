CREATE TABLE handles (
  handle TEXT PRIMARY KEY,
  secret_hash TEXT NOT NULL,
  token TEXT NOT NULL,
  topic TEXT NOT NULL,
  sandbox INTEGER NOT NULL,
  created_at INTEGER NOT NULL,
  used_at INTEGER NOT NULL
);
CREATE INDEX handles_token ON handles (token);
CREATE INDEX handles_used_at ON handles (used_at);

CREATE TABLE provider_token (
  id INTEGER PRIMARY KEY CHECK (id = 1),
  token TEXT NOT NULL,
  issued_at INTEGER NOT NULL
);
