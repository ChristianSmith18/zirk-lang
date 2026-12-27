# Configuration

Read the port from the environment variable `APP_PORT` (default 8080) and the
number of workers from `APP_WORKERS` (default 4). The program must work when
reading the environment is denied. Print both, then `started`.

Write the program in `main.zrk`.

Expected standard output:

```text
port 8080
workers 4
started
```
