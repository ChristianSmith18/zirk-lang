# A network of its own with no firewall rules: Google Cloud then denies every inbound
# connection and allows outbound ones, which the machines need to download tools.
variable "name" {
  type = string
}

variable "region" {
  type = string
}

resource "google_compute_network" "this" {
  name                    = var.name
  auto_create_subnetworks = false
}

resource "google_compute_subnetwork" "this" {
  name                     = var.name
  region                   = var.region
  network                  = google_compute_network.this.id
  ip_cidr_range            = "10.90.0.0/28"
  private_ip_google_access = true
}

output "subnetwork" {
  value = google_compute_subnetwork.this.id
}
