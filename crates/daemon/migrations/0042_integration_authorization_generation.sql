ALTER TABLE integration_authorization ADD COLUMN generation INTEGER NOT NULL DEFAULT 0;
UPDATE integration_authorization SET generation = 1;
