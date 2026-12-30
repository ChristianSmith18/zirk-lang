variable "name" {
  type = string
}

variable "zone" {
  type = string
}

variable "machine_type" {
  type = string
}

variable "disk_type" {
  type = string
}

variable "disk_size_gb" {
  type = number
}

variable "image" {
  type = string
}

variable "subnetwork" {
  type = string
}

variable "service_account_email" {
  type = string
}

variable "labels" {
  description = "Set on the machine and on its disk, so leftovers can be found without Terraform."
  type        = map(string)
}

variable "metadata" {
  type = map(string)
}

variable "max_minutes" {
  description = "Google Cloud deletes the machine after this time, whatever it is doing."
  type        = number
}
