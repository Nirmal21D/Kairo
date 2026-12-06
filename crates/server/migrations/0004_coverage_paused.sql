-- Derived cache refinement: track explicit pause intervals (`agent_stop:paused` -> `agent_start:resumed`)
-- separately from `agent_stopped_secs` ("agent not running") and `asleep_secs` ("device asleep/off").
ALTER TABLE coverage
    ADD COLUMN paused_secs INTEGER NOT NULL DEFAULT 0 CHECK (paused_secs >= 0);
