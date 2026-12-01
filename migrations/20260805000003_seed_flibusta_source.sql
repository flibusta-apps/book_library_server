INSERT INTO sources (name)
VALUES ('flibusta')
ON CONFLICT (name) DO NOTHING;
