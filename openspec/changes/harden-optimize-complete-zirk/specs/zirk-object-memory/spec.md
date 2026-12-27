## ADDED Requirements

### Requirement: Collection frequency follows live memory

After each collection the runtime SHALL set the next collection threshold to at least twice the memory that remained live, and never below the configured minimum. Total collection work for a program that keeps a growing live set SHALL grow in proportion to the memory it allocates.

#### Scenario: Large live set with temporaries
- **WHEN** a program keeps 50,000 linked objects alive and allocates 300,000 temporary ones
- **THEN** the number of collections stays logarithmic or proportional to allocated memory, not to the number of allocations

#### Scenario: Configured minimum
- **WHEN** `ZIRK_GC_THRESHOLD` is set
- **THEN** no collection is triggered by allocation below that size
