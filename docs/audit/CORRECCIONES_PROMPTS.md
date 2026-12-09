# Prompts de las correcciones de auditoría

Abre una conversación nueva por fase, con el agente dentro de la carpeta `SpeedIA`. **Haz las fases en orden y una a la vez.**

## Fase 1 — Fronteras de confianza: descargas, IPC, perfiles y archivos de estado

```
Lee docs/audit/CORRECCIONES_00_REGLAS.md, docs/audit/CORRECCIONES_ESTADO.md,
docs/plan/00_CONTEXTO.md, docs/plan/PROGRESO.md y docs/audit/CORRECCIONES_FASE_1_fronteras.md.
Ejecuta únicamente la Fase 1 siguiendo las reglas generales.
Los informes completos están en docs/audit/AUDITORIA_pasada_1.md, _2.md y _3.md.
Al terminar: actualiza CORRECCIONES_ESTADO.md y PROGRESO.md, haz commit,
entrégame el reporte y detente.
```

## Fase 2 — Sistema y procesos: restauración, energía, ciclo de vida del motor

```
Lee docs/audit/CORRECCIONES_00_REGLAS.md, docs/audit/CORRECCIONES_ESTADO.md,
docs/plan/00_CONTEXTO.md, docs/plan/PROGRESO.md y docs/audit/CORRECCIONES_FASE_2_sistema-procesos.md.
Ejecuta únicamente la Fase 2 siguiendo las reglas generales.
Los informes completos están en docs/audit/AUDITORIA_pasada_1.md, _2.md y _3.md.
Al terminar: actualiza CORRECCIONES_ESTADO.md y PROGRESO.md, haz commit,
entrégame el reporte y detente.
```

## Fase 3 — Núcleo (GGUF, planificador, autoajuste), CI, dependencias y interfaz

```
Lee docs/audit/CORRECCIONES_00_REGLAS.md, docs/audit/CORRECCIONES_ESTADO.md,
docs/plan/00_CONTEXTO.md, docs/plan/PROGRESO.md y docs/audit/CORRECCIONES_FASE_3_nucleo-ci-ui.md.
Ejecuta únicamente la Fase 3 siguiendo las reglas generales.
Los informes completos están en docs/audit/AUDITORIA_pasada_1.md, _2.md y _3.md.
Al terminar: actualiza CORRECCIONES_ESTADO.md y PROGRESO.md, haz commit,
entrégame el reporte y detente.
```

## Continuar una fase que quedó a medias

Si el agente se detuvo antes de terminar la fase (por ejemplo, por límite de contexto), abre una conversación nueva y pega:

```
Lee docs/audit/CORRECCIONES_00_REGLAS.md, docs/audit/CORRECCIONES_ESTADO.md,
docs/plan/00_CONTEXTO.md, docs/plan/PROGRESO.md y el archivo de la Fase N
(docs/audit/CORRECCIONES_FASE_N_*.md).
Continúa la Fase N desde el primer hallazgo que no esté marcado como Corregido,
No reproducible, Parcial o Sin acción en CORRECCIONES_ESTADO.md.
No repitas lo ya corregido. Al terminar: actualiza el estado, haz commit,
entrégame el reporte y detente.
```

## Verificación final (después de las tres fases)

Abre una sesión **nueva**, de solo lectura, idealmente con otro modelo:

```
Lee docs/audit/CONTEXTO_AUDITORIA_SpeedIA.md, docs/audit/CORRECCIONES_ESTADO.md
y los tres informes AUDITORIA_pasada_*.md.
Verifica, hallazgo por hallazgo, que cada uno marcado como Corregido realmente
quedó cerrado en el código actual y que su prueba cubre el problema. Busca
regresiones y problemas nuevos introducidos por las correcciones.
No modifiques ningún archivo. Guarda tu informe en docs/audit/AUDITORIA_verificacion.md,
con una fila por hallazgo: Cerrado / Parcialmente cerrado / Sigue abierto, con evidencia.
```
