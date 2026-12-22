-- Whether this server still waits for its first admin.

ALTER TABLE server ADD COLUMN setup_done INTEGER NOT NULL DEFAULT 0 CHECK (setup_done IN (0, 1));
-- When `rustfin setup-code` last opened setup to visitors whose place is not sure.
ALTER TABLE server ADD COLUMN setup_opened_at INTEGER;

UPDATE server SET setup_done = 1 WHERE EXISTS (SELECT 1 FROM accounts WHERE role = 'admin');

-- In the same write as the first admin, however that one is made. Nothing ever sets it back.
CREATE TRIGGER first_admin_ends_setup AFTER INSERT ON accounts WHEN NEW.role = 'admin' BEGIN
    UPDATE server SET setup_done = 1 WHERE setup_done = 0;
END;
