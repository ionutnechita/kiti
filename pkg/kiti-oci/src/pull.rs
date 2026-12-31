// SPDX-License-Identifier: Apache-2.0
//! Pulling one layer of an OCI artifact to a file, e.g. a Helm chart.

use std::path::Path;

use crate::manifest::{Descriptor, HELM_CHART_LAYER, ManifestKind};
use crate::{Client, Digest, OciError, Reference};

impl Client {
    /// Download the layer of media type `media_type` from the artifact
    /// manifest `r` into `dest` (atomically, verified against the layer's
    /// digest and size). Returns the layer's descriptor.
    ///
    /// `r` must name an image/artifact manifest, not an index, and the
    /// manifest must have exactly one layer of that media type.
    pub async fn pull_artifact_layer(
        &self,
        r: &Reference,
        media_type: &str,
        dest: &Path,
    ) -> Result<Descriptor, OciError> {
        let (_, layer) = self.artifact_layer(r, media_type).await?;
        self.pull_blob_to_file(r, &layer.digest, Some(layer.size), dest)
            .await?;
        tracing::info!(artifact = %r, digest = %layer.digest, dest = %dest.display(), "artifact layer pulled");
        Ok(layer)
    }

    /// The digest of the artifact manifest `r` and its only layer of media
    /// type `media_type`.
    pub(crate) async fn artifact_layer(
        &self,
        r: &Reference,
        media_type: &str,
    ) -> Result<(Digest, Descriptor), OciError> {
        let manifest = self.get_manifest(r).await?;
        let ManifestKind::Image(m) = manifest.parse()? else {
            return Err(OciError::UnsupportedMediaType {
                what: format!("artifact {r}"),
                media_type: manifest.media_type,
            });
        };
        let mut layers = m.layers;
        layers.retain(|l| l.media_type == media_type);
        match <[Descriptor; 1]>::try_from(layers) {
            Ok([layer]) => Ok((manifest.digest, layer)),
            Err(layers) => Err(OciError::LayerNotFound {
                what: format!("artifact {r}"),
                media_type: media_type.to_owned(),
                found: layers.len(),
            }),
        }
    }

    /// Download the chart archive (`.tgz`) of the Helm chart `r`
    /// (`oci://registry/repo:version`) into `dest`.
    pub async fn pull_helm_chart(
        &self,
        r: &Reference,
        dest: &Path,
    ) -> Result<Descriptor, OciError> {
        self.pull_artifact_layer(r, HELM_CHART_LAYER, dest).await
    }
}
