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
    condition     = length(setsubtract(var.systems, ["linux", "windows"])) == 0
    error_message = "systems accepts only \"linux\" and \"windows\"."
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

variable "machine_type" {
  type    = string
  default = "c3d-standard-8"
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
