# Enables the APIs the test machines need. They are never disabled on destroy: other workloads
# in the same project may depend on them.
variable "project_id" {
  type = string
}

resource "google_project_service" "this" {
  for_each = toset(["compute.googleapis.com", "iam.googleapis.com", "storage.googleapis.com"])

  project                    = var.project_id
  service                    = each.value
  disable_on_destroy         = false
  disable_dependent_services = false
}
