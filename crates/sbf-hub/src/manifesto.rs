//! O manifesto do plugin (`manifesto.json`, no schema `plugin-manifest` do SDK) e o ícone "bolso"
//! (`docs/marca/icone-bolso.svg`), que a ponte publica pelo `PUT` de ícone.
//!
//! O registro do plugin no Gateway é do CEO (`scripts/hub/ligar-hub-sbf.sh`); `sbf hub manifesto`
//! só imprime o texto abaixo.

use serde_json::{Value, json};

/// O id do plugin no Hub.
pub const ID_DO_PLUGIN: &str = "br.chico.seu-bolso-feliz";
/// O id do ícone (o `icon` do manifesto).
pub const ID_DO_ICONE: &str = "bolso";
/// O manifesto, como o Gateway o recebe.
pub const MANIFESTO: &str = include_str!("../manifesto.json");
/// O SVG do ícone (740 bytes; o Gateway aceita até 32 KiB, sem `style`, `script` nem `image`).
pub const ICONE_SVG: &[u8] = include_bytes!("../../../docs/marca/icone-bolso.svg");
/// O tamanho máximo de um ícone no Gateway.
pub const MAXIMO_DO_ICONE: usize = 32 * 1024;

/// O corpo do `PUT /v1/plugins/{id}/icons/bolso` (`schemaVersion`, `iconId`, `version`, `format`,
/// `data`).
#[must_use]
pub fn corpo_do_icone(versao: i64) -> Value {
    json!({
        "schemaVersion": 1,
        "iconId": ID_DO_ICONE,
        "version": versao,
        "format": "svg",
        "data": String::from_utf8_lossy(ICONE_SVG),
    })
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn o_manifesto_e_declarativo_com_a_tela_inicial_e_o_icone() {
        let m: Value = serde_json::from_str(MANIFESTO).expect("json");
        assert_eq!(m["type"], "declarative");
        assert_eq!(m["id"], ID_DO_PLUGIN);
        assert_eq!(m["name"], "Seu Bolso Feliz");
        // Cards por ciclo (SDK 0.8): o plugin abre no carrossel `ciclos` e publica o detalhe sob
        // demanda. Não há mais `homeScreen`.
        assert_eq!(m["homeGroup"], "ciclos");
        assert!(m.get("homeScreen").is_none());
        assert_eq!(m["onDemand"], json!({"actionId": "abrir-tela"}));
        assert_eq!(m["icon"], ID_DO_ICONE);
        // F3: o SBF recebe o comprovante compartilhado (D13). Só imagem e PDF; link segue no DAG.
        assert_eq!(m["requestedCapabilities"], json!(["share.receive"]));
        assert_eq!(
            m["shareTargets"],
            json!([{
                "id": "comprovante",
                "label": "Comprovante no SBF",
                "accepts": ["image", "pdf"],
                "suggestFor": ["receipt"]
            }])
        );
        assert_eq!(m["minHubVersion"], "0.14.0");
        assert_eq!(m["minSdkVersion"], "0.8.0");
        assert_eq!(m["schemaVersion"], 1);
        // Só os campos que o schema do manifesto conhece.
        let conhecidos = [
            "schemaVersion",
            "id",
            "name",
            "version",
            "type",
            "minHubVersion",
            "minSdkVersion",
            "requestedCapabilities",
            "enabled",
            "icon",
            "homeGroup",
            "onDemand",
            "route",
            "shareTargets",
            "links",
        ];
        for k in m.as_object().unwrap().keys() {
            assert!(
                conhecidos.contains(&k.as_str()),
                "campo fora do schema: {k}"
            );
        }
    }

    #[test]
    fn o_icone_cabe_nos_limites_do_gateway() {
        assert!(
            ICONE_SVG.len() <= MAXIMO_DO_ICONE,
            "{} bytes",
            ICONE_SVG.len()
        );
        let texto = std::str::from_utf8(ICONE_SVG)
            .expect("utf-8")
            .to_lowercase();
        for proibido in [
            "<style",
            "<script",
            "<image",
            "<foreignobject",
            "onload",
            "javascript:",
        ] {
            assert!(!texto.contains(proibido), "o SVG não pode ter {proibido}");
        }
        assert!(texto.contains("<svg"));
        // O PNG 512 acompanha o SVG em docs/marca (F1-CA-17).
        let png = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../docs/marca/icone-bolso-512.png");
        assert!(png.exists());
        let corpo = corpo_do_icone(42);
        assert_eq!(corpo["iconId"], "bolso");
        assert_eq!(corpo["format"], "svg");
        assert!(corpo["data"].as_str().unwrap().len() <= 49_152);
    }
}
