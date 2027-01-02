variable "project_id" {
  description = "Google Cloud project. No default on purpose."
  type        = string
}

variable "region" {
  type    = string
  default = "us-central1"
}

variable "zone" {
  type    = string
  default = "us-central1-a"
}

variable "systems" {
  description = "Machines that exist now. Empty, the default, creates none and removes any left."
  type        = set(string)
  default     = []

  validation {
    condition     = length(setsubtract(var.systems, ["linux", "linux-arm", "windows"])) == 0
    error_message = "systems accepts only \"linux\", \"linux-arm\", and \"windows\"."
  }
}

variable "run_id" {
  type    = string
  default = ""

  validation {
    condition     = length(var.systems) == 0 || can(regex("^[a-z0-9-]{8,40}$", var.run_id))
    error_message = "run_id is required when systems is not empty."
  }
}

variable "test_filter" {
  description = "Optional nextest filter expression, for a short run."
  type        = string
  default     = ""
}

variable "kit_program" {
  description = "The program of the measurement kit to run, when the machine finds a kit."
  type        = string
  default     = "waits.sh"

  validation {
    condition     = can(regex("^[a-z0-9][a-z0-9-]*\\.sh$", var.kit_program))
    error_message = "kit_program must be a plain name that ends in .sh."
  }
}

variable "kit_only" {
  description = "Runs only the kit, without the tests of Zirk."
  type        = bool
  default     = false
}

variable "disk_size_gb" {
  type    = number
  default = 100
}

variable "max_minutes" {
  type    = number
  default = 150

  validation {
    condition     = var.max_minutes >= 30 && var.max_minutes <= 240
    error_message = "max_minutes must be between 30 and 240."
  }
}
