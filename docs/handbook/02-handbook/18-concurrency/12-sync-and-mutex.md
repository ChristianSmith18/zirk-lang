# Synchronization and Mutexes

> **Estado:** `Mutex<T>`, `RwLock<T>`, `Semaphore`, `Barrier` y `Once<T>`
> están disponibles para programas nativos; `ConditionVariable` sigue siendo
> solo diseño. La API completa está en
> [`std.sync`](../../04-standard-library/10-std-sync.md).

`Mutex<T>` protege un payload administrado por el GC y expone acceso escribible
solo dentro de `mutex.with((value: T): T => { ... })`. La vista no puede escapar,
capturarse ni sobrevivir a la llamada. El callback no puede suspender, bloquear,
crear tareas ni cruzar puntos seguros; las lecturas de metadatos no asignantes
de tipos nativos están permitidas. La espera del mutex usa la cola cooperativa,
es FIFO y no reentrante; la cancelación quita al waiter de la cola. El runtime
desbloquea antes de propagar una excepción de Zirk y también libera durante un
unwind nativo. No existe estado de poisoning.

Prefiere canales o valores inmutables cuando la transferencia de propiedad represente mejor el diseño.

`RwLock<T>`, `Semaphore`, `Barrier` y `Once<T>` son tipos de biblioteca
estándar (`import { RwLock } from std.sync;`), no sintaxis adicional.

---

**Previous:** [← Workers by Composition](11-workers-by-composition.md) · **Next:** [ Atomics](13-atomics.md)
