-- Derived cache refinement: track time when the agent was cleanly stopped
-- (`agent_stop` -> `agent_start`) separately from OS sleep/power-off (`suspend`/`shutdown`/`boot`).
ALTER TABLE coverage
    ADD COLUMN agent_stopped_secs INTEGER NOT NULL DEFAULT 0 CHECK (agent_stopped_secs >= 0);
