# Private bucket that carries the source in and the results out.
#   source/<run>/<system>/   deleted by the machine once it has read it
#   results/<run>/<system>/  deleted by the local command once it has downloaded it
# The expiry rules only matter when both of those fail.
variable "name" {
  type = string
}

variable "location" {
  type = string
}

variable "labels" {
  type = map(string)
}

variable "machine_members" {
  description = "IAM member of the machine of each system."
  type        = map(string)
}

variable "project_id" {
  type = string
}

resource "google_storage_bucket" "this" {
  name                        = var.name
  location                    = var.location
  labels                      = var.labels
  uniform_bucket_level_access = true
  public_access_prevention    = "enforced"
  force_destroy               = true

  # A deleted object must be gone, not recoverable for a week.
  soft_delete_policy {
    retention_duration_seconds = 0
  }

  lifecycle_rule {
    condition {
      age            = 1
      matches_prefix = ["source/"]
    }
    action {
      type = "Delete"
    }
  }

  lifecycle_rule {
    condition {
      age = 3
    }
    action {
      type = "Delete"
    }
  }
}

# Replaces the default policy, which also lets every project editor and viewer read the bucket.
# Roles granted on the whole project still apply.
data "google_iam_policy" "this" {
  # Each machine reaches only source/<run>/<its system>/ and results/<run>/<its system>/.
  # Comparing both extracts keeps <run> to a single folder name.
  dynamic "binding" {
    for_each = var.machine_members
    content {
      role    = "roles/storage.objectUser"
      members = [binding.value]
      condition {
        title = "only-${binding.key}"
        expression = join(" || ", [for folder in ["source", "results"] : join(" && ", [
          "(resource.name.startsWith('projects/_/buckets/${var.name}/objects/${folder}/')",
          "resource.name.extract('/objects/${folder}/{run}/${binding.key}/') != ''",
          "resource.name.extract('/objects/${folder}/{run}/${binding.key}/') == resource.name.extract('/objects/${folder}/{run}/'))",
        ])])
      }
    }
  }
  binding {
    role    = "roles/storage.legacyBucketOwner"
    members = ["projectOwner:${var.project_id}"]
  }
  binding {
    role    = "roles/storage.legacyObjectOwner"
    members = ["projectOwner:${var.project_id}"]
  }
}

resource "google_storage_bucket_iam_policy" "this" {
  bucket      = google_storage_bucket.this.name
  policy_data = data.google_iam_policy.this.policy_data
}

output "name" {
  value      = google_storage_bucket.this.name
  depends_on = [google_storage_bucket_iam_policy.this]
}
