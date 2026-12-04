ALTER TABLE jobs ADD COLUMN IF NOT EXISTS item TEXT;
ALTER TABLE jobs ADD COLUMN IF NOT EXISTS interval_seconds INTEGER CHECK (interval_seconds IS NULL OR interval_seconds >= 60);
ALTER TABLE jobs ADD COLUMN IF NOT EXISTS next_run_at TIMESTAMPTZ;
ALTER TABLE jobs ADD COLUMN IF NOT EXISTS run_count INTEGER NOT NULL DEFAULT 0;

ALTER TABLE scraped_results ADD COLUMN IF NOT EXISTS changed BOOLEAN NOT NULL DEFAULT true;
ALTER TABLE scraped_results ADD COLUMN IF NOT EXISTS changes JSONB NOT NULL DEFAULT '[]';

CREATE INDEX IF NOT EXISTS idx_jobs_next_run ON jobs (next_run_at) WHERE status = 'scheduled';
CREATE INDEX IF NOT EXISTS idx_results_job_created ON scraped_results (job_id, created_at DESC);
