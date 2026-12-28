terraform {
  required_version = ">= 1.9.0"

  # The bucket is passed by infra/scripts/terraform.sh, because its name contains the project.
  backend "gcs" {
    prefix = "envs/tests"
  }

  required_providers {
    google = {
      source  = "hashicorp/google"
      version = "~> 7.0"
    }
  }
}

provider "google" {
  project = var.project_id
  region  = var.region
}
