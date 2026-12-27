## Purpose

Defines the official guide that teaches coding agents to write Zirk, what it covers, and how it is kept true to the delivered compiler.

## ADDED Requirements

### Requirement: The repository provides a guide for agents that write Zirk

The repository SHALL provide a guide in the Agent Skills layout, with a main page short enough to be read whole and references that are read when needed. It SHALL cover the write, check, and repair loop, a complete program, program structure and imports, errors and nullability, permissions, concurrency, and the habits from other languages that fail in Zirk. It SHALL be about writing Zirk programs, not about developing the compiler.

#### Scenario: Agent without prior knowledge
- **WHEN** an agent reads only the main page
- **THEN** it finds how to check a program, a complete program to start from, and where to look up an API

### Requirement: Guide examples are executed

Every complete program in the guide SHALL be compiled and run by the test suite and its output compared with the output the guide shows. Every example presented as wrong SHALL be rejected with the code the guide shows. Fragments that are neither SHALL be marked as such.

#### Scenario: Language change breaks an example
- **WHEN** a guide program stops compiling
- **THEN** the test suite fails and names the file and the example

### Requirement: The guide describes delivered behavior only

The guide SHALL present only features the compiler delivers, and SHALL name notable features that are specified but not available so that agents do not try them.

#### Scenario: Specified but undelivered feature
- **WHEN** a feature appears in the language specification without implementation
- **THEN** the guide does not use it in an example
